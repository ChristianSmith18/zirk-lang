## ADDED Requirements

### Requirement: The question of the start covers packages
For each resource that the manifest of the application names, except one of `secrets.read`, the question SHALL show the direct dependencies that declare its capability. Approving it SHALL approve that exact resource for each of them, in a record of its own.

#### Scenario: A framework opens the listener
- **WHEN** the application names `network.listen: "127.0.0.1:3000"`, a direct dependency declares `network.listen`, and the person answers `y`
- **THEN** the listener of the dependency opens without another question

#### Scenario: A resource that the application does not name
- **WHEN** the same dependency listens on another address
- **THEN** it is asked for at that moment, under the name of the package

#### Scenario: A package that does not declare the capability
- **WHEN** a dependency does not declare `network.listen`
- **THEN** the question does not show it, and it receives no approval
