## ADDED Requirements

### Requirement: HTTP servers accept generated typed route tables
`std.http` SHALL accept compiler-validated route tables generated from typed framework descriptors. Registration SHALL preserve each handler's callable contract, parameter binding schema, response contract, source provenance, existing middleware order, request-scope ownership, permission checks, cancellation, resource limits, and server error boundaries. Runtime route discovery by string-named method lookup SHALL NOT be required.

#### Scenario: Generated route table serves a typed request
- **WHEN** an authorized server starts with a valid generated route table and receives a matching request
- **THEN** it parses and binds declared parameters, validates them, and invokes the referenced typed handler inside the normal request scope

#### Scenario: Generated route table is malformed
- **WHEN** a route table contains a duplicate route, incompatible handler signature, or invalid binding
- **THEN** compilation or startup validation fails before the listener accepts requests and reports the originating source declarations

#### Scenario: Package route metadata is imported
- **WHEN** a server consumes a route table from a locked package artifact
- **THEN** it verifies the artifact and package identity before registration and preserves the producer's diagnostic provenance
