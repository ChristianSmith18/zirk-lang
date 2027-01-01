## ADDED Requirements

### Requirement: Approval of a compiled program
`zirk permissions approve` SHALL show what the manifests in a compiled program name, without running it, and SHALL save the answer of a person in a terminal for that exact file. A program started directly SHALL have what was approved for it.

#### Scenario: Started again
- **WHEN** an approved program starts again
- **THEN** it has the approved resources, and nothing is asked

#### Scenario: Built again without a change
- **WHEN** `zirk build` writes an approved program from the same code
- **THEN** it is still approved

#### Scenario: Another file
- **WHEN** the file was copied or changed by something else than `zirk build`
- **THEN** the approval does not count for it
- **AND** approving it asks a person again, also when it carries the same list

#### Scenario: The manifest names less
- **WHEN** a resource is taken out of the manifest and the program is built again
- **THEN** the program does not have that resource, whatever was approved before

#### Scenario: A package changed
- **WHEN** the code of one package changed and the program is approved again
- **THEN** the question names that package, asks for what is for it, and lists apart what stays approved

#### Scenario: Without a terminal
- **WHEN** `approve` runs without a terminal
- **THEN** nothing is approved

### Requirement: Approval on a server
On Linux, a program without a saved approval SHALL read `/etc/zirk/permissions`. The file MUST count only if it and each directory above belong to root, are not links, and nobody else can write them.

#### Scenario: The exported file
- **WHEN** the file that `zirk permissions export` wrote is there and the program is the one that was approved
- **THEN** the program has the approved resources

#### Scenario: Somebody else could have written it
- **WHEN** the file or its directory can be written by another user
- **THEN** it is ignored, and the log says why

#### Scenario: A part with other code
- **WHEN** the hash of one package is not the one in the file
- **THEN** that package loses its permissions, the others keep theirs, and the log names it

### Requirement: Everything allowed in one run
`zirk run --allow-all`, and `ZIRK_ALLOW_ALL=1` for a compiled program, SHALL allow what the program asks for until it ends, without a question. It MUST NOT save anything, and the program MUST NOT see the variable.

#### Scenario: The next run
- **WHEN** a project runs with `--allow-all` and then without it
- **THEN** the second run has only what was approved before

#### Scenario: What is always closed
- **WHEN** everything is allowed and the program opens the directory of the approvals
- **THEN** it is denied

#### Scenario: The credentials of a cloud machine
- **WHEN** a program connects to `169.254.169.254`, with any approval or with everything allowed
- **THEN** it is denied
