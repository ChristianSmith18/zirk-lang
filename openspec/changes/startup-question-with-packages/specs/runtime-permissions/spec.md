## ADDED Requirements

### Requirement: The question of the start covers packages
For each resource that the manifest of the application names, except one of `secrets.read` or `native.call`, the question SHALL show the direct dependencies that declare its capability. Approving it SHALL approve that exact resource for each of them, in a record of its own.

#### Scenario: A framework opens the listener
- **WHEN** the application names `network.listen: "127.0.0.1:3000"`, a direct dependency declares `network.listen`, and the person answers `y`
- **THEN** the listener of the dependency opens without another question

#### Scenario: A resource that the application does not name
- **WHEN** the same dependency listens on another address
- **THEN** it is asked for at that moment, under the name of the package

#### Scenario: A package that does not declare the capability
- **WHEN** a dependency does not declare `network.listen`
- **THEN** the question does not show it, and it receives no approval

#### Scenario: A dependency of a dependency
- **WHEN** a package that is not in `dependencies` of the application uses the same resource
- **THEN** it is asked for at that moment, under its own name

### Requirement: Revoke one requester
`zirk permissions revoke <project> --only <name>` SHALL remove the approvals of the project itself or of one of its packages, and MUST keep the others.

#### Scenario: A framework loses its access
- **WHEN** the approvals of a package are revoked and the program starts again
- **THEN** the question has only the resources of that package, and the application keeps its own
