## ADDED Requirements

### Requirement: Each C library has a permission of its own
The program SHALL ask for each C library of the application and of its packages when it starts, and SHALL say that C is not limited by the other permissions. The approval SHALL be of one library of one requester. A call without it MUST throw `PermissionDeniedError` before the C function runs. An approval of `native functions` MUST NOT cover a library.

#### Scenario: The first run
- **WHEN** a person runs a project with the C library `prices` in a terminal
- **THEN** the question of the start names it, and warns of what C can do

#### Scenario: Nobody can answer
- **WHEN** the same program runs without a terminal and without an approval
- **THEN** the call throws `PermissionDeniedError` and the C function does not run

#### Scenario: The C of a package changes
- **WHEN** a header of an approved package changes and the package is installed again
- **THEN** the program asks again

#### Scenario: The C of the project changes
- **WHEN** the person edits the C of the application and uses `zirk run` again
- **THEN** it asks nothing, and a program approved as a file needs a new approval

#### Scenario: A package calls the C of the application
- **WHEN** a package calls a function of a C library that is not its own
- **THEN** the call needs the approval of that library and the one of the package for native functions
