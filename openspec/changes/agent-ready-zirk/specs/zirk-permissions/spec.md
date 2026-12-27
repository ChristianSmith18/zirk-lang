## ADDED Requirements

### Requirement: One run can be limited to exact resources

`zirk run --only CAPABILITY=RESOURCE` SHALL limit that run to the listed resources. A limit SHALL only narrow: an operation proceeds only if it is both listed and already approved for its requester. A limited run SHALL NOT prompt, save approvals, or edit the manifest.

#### Scenario: Approved but not listed
- **WHEN** a program has saved consent for two files and the run lists one
- **THEN** access to the other file is denied without a prompt

#### Scenario: Listed but not approved
- **WHEN** the run lists a resource that no one approved
- **THEN** access is denied, and listing it grants nothing

### Requirement: Denials are available as data

A run SHALL be able to write each denied operation as a structured record with the capability, exact resource, requester, and dependency path. Records SHALL NOT contain secret values and SHALL stay separate from the program's own output.

#### Scenario: Agent reports a missing permission
- **WHEN** a limited run is denied a network connection from a dependency
- **THEN** the record names the destination and the dependency, so a person can decide
