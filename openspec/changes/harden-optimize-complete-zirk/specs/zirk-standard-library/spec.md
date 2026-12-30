## ADDED Requirements

### Requirement: Library declarations do not collide with program declarations

A name declared by a standard library module SHALL be visible to a program only when the program imports it. A program declaration SHALL compile when it shares its name with a library declaration that the program does not import, and the library SHALL keep using its own declaration.

#### Scenario: A program class shares the name of an unimported library class
- **WHEN** a program imports only `URL` from `std.http` and declares its own class `HTTPHeaders`
- **THEN** the program compiles, its own class behaves as declared, and `std.http` keeps using the library class

### Requirement: Process execution is available without a shell

`std.process` SHALL provide `Process.run` and `Process.spawn` with separate executable and arguments, bounded capture, explicit environment and working directory, timeout, and cooperative cancellation. A nonzero exit SHALL be a successful result. Execution SHALL require `process.execute` consent for the canonical executable and arguments; shell execution SHALL be a separate API under `process.shell`. Leaving the owning scope SHALL terminate and reap the child.

#### Scenario: Nonzero exit
- **WHEN** `Process.run` starts an approved program that exits with 3
- **THEN** the result is successful and reports exit code 3

#### Scenario: Argument with shell syntax
- **WHEN** an argument contains `; rm -rf x`
- **THEN** the program receives it as one literal argument

#### Scenario: Owner scope is cancelled
- **WHEN** the scope that owns a child process is cancelled
- **THEN** the child is terminated and reaped

### Requirement: System and platform information is read-only and non-identifying

`std.system` SHALL provide `System`, `Platform`, and bounded shutdown signals as specified, without exposing machine, user, or hardware identifiers.

#### Scenario: Platform query
- **WHEN** a program reads `Platform.target`
- **THEN** it receives the operating system, architecture, family, and ABI of the generated code

### Requirement: Synchronization primitives are importable

`std.sync` SHALL export `Mutex`, `RwLock`, `Semaphore`, `Barrier`, `Once`, and `Atomic` with the behavior of the `synchronization` capability.

#### Scenario: Import and use
- **WHEN** a program imports `RwLock` and `Semaphore` from `std.sync` and uses them from concurrent tasks
- **THEN** it compiles and follows their specified admission order

### Requirement: Type identity is queryable

`std.reflect` SHALL expose equality, `is(T)`, short and qualified names, `TypeKind`, generic arguments, and declared relationships for `value.type()` and `T.type()`, and SHALL NOT expose members, decorators, or layout.

#### Scenario: Generic arguments
- **WHEN** a program queries the type of a `List<Int32>`
- **THEN** it reports the list kind with `Int32` as its only argument

#### Scenario: A value seen through a wider type
- **WHEN** a program holds a `Box<String>` as `Object`, as a contract or as a base class and calls `type()`
- **THEN** it reports `Box<String>`, and a plain object reports `Object`

#### Scenario: A value that may hold several types
- **WHEN** a program calls `type()` on a nullable, union, `Dynamic` or `Stringifiable` value
- **THEN** it is rejected at compile time with a diagnostic that asks to narrow the value

#### Scenario: A value that is not an object
- **WHEN** a program calls `type()` on a number, string, list or enum value
- **THEN** it reports the static type of the value, which is the type it has
