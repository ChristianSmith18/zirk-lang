## ADDED Requirements

### Requirement: Browser decorator coverage is explicit and fail-closed
The browser compiler SHALL implement decorator expansion for every matrix row marked browser-supported. For excluded or unavailable rows, it SHALL return a stable capability diagnostic before run and SHALL preserve decorator application and origin metadata in the response. Browser execution SHALL NOT silently omit an application or claim parity without linked evidence.

#### Scenario: Browser-supported decorator executes
- **WHEN** browser run receives a valid program using a supported decorator row within request limits
- **THEN** it executes the expanded program and returns the same documented observable result as the interpreter

#### Scenario: Browser receives an unsupported decorator row
- **WHEN** browser check or run receives a decorator combination excluded by the matrix
- **THEN** it returns the stable capability diagnostic with the original application span and performs no partial execution
