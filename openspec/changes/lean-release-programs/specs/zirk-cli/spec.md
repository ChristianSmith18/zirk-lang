## ADDED Requirements

### Requirement: A release program carries only what it uses
`zirk build --release` SHALL leave out of the program the parts of the runtime, of the standard library and of the libraries that the program cannot reach, and the names of its functions.

#### Scenario: A program that prints a text
- **WHEN** a person builds with `--release` a program that only prints a text
- **THEN** the program does not contain the network, HTTP or encryption

#### Scenario: A server without a certificate
- **WHEN** a person builds with `--release` a server that only listens over `tcp`
- **THEN** the program does not contain encryption, cookies, regular expressions or the HTTP client

#### Scenario: A function of a library that nothing calls
- **WHEN** a program imports one function of a library that has others
- **THEN** the program does not contain the others

#### Scenario: Debug information
- **WHEN** a person builds with `--debug-info`
- **THEN** the program keeps the names of its functions
