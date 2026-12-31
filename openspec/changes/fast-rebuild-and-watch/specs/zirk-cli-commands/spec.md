## ADDED Requirements

### Requirement: `zirk watch` restarts a program when its files change

`zirk watch` SHALL accept the arguments of `zirk run`, build and start the program, and build it again when a file the build used changes. After a successful build it SHALL end the previous program and start the new one. Changes that arrive together SHALL cause one restart.

#### Scenario: Saving a source

- **WHEN** a source of the program is saved while `zirk watch` is open
- **THEN** the program is built, the previous one ends, and the new one starts

### Requirement: A failed build does not stop the program

When a build fails, `zirk watch` SHALL show its diagnostics and leave the previous program running.

#### Scenario: A server with a mistake in the new code

- **WHEN** a file is saved with an error while a server runs under `zirk watch`
- **THEN** the error is shown and the server goes on answering with the previous code

### Requirement: `zirk watch` leaves no process behind

`zirk watch` SHALL end the program it started, and what that program started, when it restarts it and when it closes.

#### Scenario: Closing with Ctrl-C

- **WHEN** the user presses Ctrl-C
- **THEN** the program receives the signal, has a limited time to finish, and no process of it remains
