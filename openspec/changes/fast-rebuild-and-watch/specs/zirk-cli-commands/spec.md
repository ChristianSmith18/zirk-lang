## ADDED Requirements

### Requirement: `zirk watch` restarts a program when its files change

`zirk watch` SHALL accept the arguments of `zirk run`, build and start the program, and build it again when a file the build used changes. After a successful build it SHALL apply the change to the running program, or end it and start the new one. Changes that arrive together SHALL be applied once.

#### Scenario: Saving a source

- **WHEN** a source of the program is saved while `zirk watch` is open
- **THEN** the program is built and the new code takes the place of the previous one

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

### Requirement: A running program receives only changes that fit it

`zirk watch` SHALL apply a change to the running program only when no layout, global, or initialization changed. Otherwise it SHALL restart the program and say why. Code SHALL never receive an object made with another layout.

#### Scenario: The body of a handler

- **WHEN** only the body of a handler of a server changes
- **THEN** the next request uses the new code, and the objects and connections of the server remain

#### Scenario: A function that already ran

- **WHEN** the body of a function that runs when the program starts changes, such as the constructor of a singleton
- **THEN** the program restarts, because the change would otherwise do nothing

#### Scenario: A new field

- **WHEN** a class gains a field
- **THEN** the program restarts and `zirk watch` says that the class changed
