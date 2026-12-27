## ADDED Requirements

### Requirement: Package publication validates and safely reports outcomes

The package publication command SHALL validate project identity, package metadata, public API, artifact integrity, signing credential availability, and registry trust before making a version resolvable. It SHALL use staged immutable publication and SHALL report success only after atomic registry acceptance. User-visible output and errors SHALL NOT disclose private signing material.

#### Scenario: Invalid package is published
- **WHEN** package validation or signing fails before registry acceptance
- **THEN** the command returns a stable actionable error and the version remains unresolvable

#### Scenario: Publication succeeds
- **WHEN** validation, signing, upload, and registry finalization succeed
- **THEN** the command reports the logical package identity, version, and verified artifact digest
