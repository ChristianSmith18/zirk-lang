## ADDED Requirements

### Requirement: Exact resources in requires
`requires` SHALL accept a resource after a capability. The declaration MUST NOT grant it.

#### Scenario: An invalid resource
- **WHEN** a manifest has `network.listen: "somewhere";`
- **THEN** reading it reports the line and the form that the resource has

### Requirement: One question at the start
A program with a terminal SHALL ask once, before its own code runs, for every named resource without an approval. `y` SHALL approve exactly those, each for its requester.

#### Scenario: Three resources
- **WHEN** a program names two variables and an address, and none is approved
- **THEN** one question lists the three, and after `y` using them asks nothing

#### Scenario: The answer is no
- **WHEN** the person answers `n`
- **THEN** the program starts, each of those operations is denied without another question, and nothing is saved

#### Scenario: A resource that was not named
- **WHEN** the program reaches an operation on a resource that `requires` does not name
- **THEN** it asks for it at that moment, as before

#### Scenario: Without a terminal
- **WHEN** the program starts without a terminal and a named resource is not approved
- **THEN** nothing is asked or approved
