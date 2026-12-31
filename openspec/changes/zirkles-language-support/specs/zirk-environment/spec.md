## ADDED Requirements

### Requirement: Variables can come from an environment file

`EnvFile.load(path)` in `std.environment::file` SHALL read an environment file and return an immutable value with `get`, `get_secret`, and `contains`. Without a path it SHALL read `.env` in the working directory. It SHALL NOT change the environment of the process, and reading the file SHALL need the same permission as any other file.

#### Scenario: Default file does not exist

- **WHEN** a program calls `EnvFile.load()` and there is no `.env`
- **THEN** it receives a value without variables of its own, which still reads those of the system

#### Scenario: Named file does not exist

- **WHEN** a program calls `EnvFile.load("production.env")` and that file does not exist
- **THEN** it receives `EnvFileError.NotFound`

### Requirement: The system wins over the file

A variable SHALL take its value from the system when it is there, and from the file only when the system answers that it is missing. Any other answer of the system, a denied permission included, SHALL be returned as it is.

#### Scenario: Variable in both places

- **WHEN** `PORT` is `9000` in the system and `8080` in the file
- **THEN** `get<Int32>("PORT")` returns `9000`

#### Scenario: Permission denied

- **WHEN** the program may not read `PORT` from the system and the file has it
- **THEN** `get("PORT")` returns `EnvironmentError.PermissionDenied`

### Requirement: Errors do not show values

A malformed line SHALL be reported by its number only. No error of an environment file, and no text form of a loaded one, SHALL contain a name or a value from it.

#### Scenario: Unclosed quote

- **WHEN** line 3 of the file is `TOKEN="abc`
- **THEN** loading returns `EnvFileError.Syntax(3)`
