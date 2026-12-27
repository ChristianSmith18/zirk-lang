## ADDED Requirements

### Requirement: Path exposes stem and extension operations

`Path` SHALL provide `stem()`, `extension()`, `with_name(name)`, `with_stem(stem)`, and `with_extension(extension)` as lexical operations. A leading dot SHALL NOT start an extension, only the last extension SHALL be separated, and a path without a final name SHALL return `null` for `stem` and `extension`. A replacement that contains a separator or NUL SHALL return a typed invalid-path error.

#### Scenario: Compound name
- **WHEN** a program reads `Path("a/archive.tar.gz")`
- **THEN** `stem()` is `archive.tar` and `extension()` is `gz`

#### Scenario: Hidden file
- **WHEN** a program reads `Path(".gitignore")`
- **THEN** `stem()` is `.gitignore` and `extension()` is `null`

#### Scenario: Replacement escapes the directory
- **WHEN** `with_name("../x")` is called
- **THEN** it returns a typed invalid-path error

### Requirement: Path styles are explicit

`PathStyle` SHALL name `Posix` and `Windows`. Lexical operations SHALL use the target's style by default and SHALL accept an explicit style, so a program can process paths of another platform without host access.

#### Scenario: Windows path on another target
- **WHEN** a program on Linux reads the components of `C:\data\x.txt` with `PathStyle.Windows`
- **THEN** it receives the drive, `data`, and `x.txt`

### Requirement: Physical identity is a separate authorized query

`Path.same_file(other)` SHALL report whether two paths resolve to the same filesystem object. It SHALL require `filesystem.metadata` for both paths, follow links, and return typed errors for absence, denial, and host failures.

#### Scenario: Link and target
- **WHEN** one path is a link to the other
- **THEN** the result is `Ok(true)` although lexical `equals` is false

#### Scenario: One path is denied
- **WHEN** consent is missing for the second path
- **THEN** the result is a typed permission error

### Requirement: Native paths that are not Unicode are preserved

Paths returned by directory iteration, link reading, canonicalization, and watchers SHALL preserve native spellings that are not valid Unicode, and such a `Path` SHALL be usable in every filesystem operation. `to_text()` SHALL return `null` for it, `as_string()` SHALL return a display form with replacement characters, and `native_bytes()` with `Path.from_native_bytes(bytes)` SHALL round-trip. Permission checks SHALL use the exact native spelling and SHALL NOT match a different path with the same display form.

#### Scenario: Open an entry with an invalid name
- **WHEN** a Linux directory contains a file whose name is not valid UTF-8 and a program opens the entry it iterated
- **THEN** the correct file is opened

#### Scenario: Equal display form
- **WHEN** consent exists for one path and another path has the same display form
- **THEN** the second path is still denied

### Requirement: Single files can be copied, moved, and removed

`File.copy(source, destination, replace)`, `File.move(source, destination, replace)`, and `File.remove(path)` SHALL operate on one non-directory entry with typed results. `copy` SHALL require read and write authority for the respective paths and return the number of bytes copied. With `replace` false, an existing destination SHALL cause `AlreadyExists` without a race window. A failed copy SHALL NOT leave a partial destination. Copying a path onto itself SHALL fail without changing the file. `remove` SHALL remove a link, not its target.

#### Scenario: Destination exists
- **WHEN** `File.copy(a, b, false)` runs and `b` exists
- **THEN** it returns the already-exists error and `b` is unchanged

#### Scenario: Copy onto itself
- **WHEN** the destination is a link or alternate spelling of the source
- **THEN** the operation fails and the content is intact

#### Scenario: Copy is interrupted
- **WHEN** a copy fails or is cancelled after some bytes
- **THEN** the destination has its previous content or is absent

## MODIFIED Requirements

### Requirement: Path is an immutable value with distinct lexical and filesystem operations

`std.path` SHALL expose an immutable `Path` value constructed from a string and supporting string conversion, joining, basic component access, parent/name access, lexical normalization, and explicit lexical equality. These lexical operations SHALL NOT access the host filesystem or require filesystem consent. Lexical normalization SHALL NOT be treated as proof of existence, canonical identity, containment, or authorization. Filesystem-aware `absolute` and `canonicalize` operations SHALL return typed results and SHALL use the filesystem permission boundary. `absolute` SHALL require `filesystem.read` for the resulting path; `canonicalize` SHALL require `filesystem.metadata`. Physical identity SHALL be queried only through `same_file`. Equality SHALL mean lexical equality under documented target path rules, not physical file identity.

#### Scenario: Join path segments without touching the filesystem
- **WHEN** a program constructs `Path("data").join("settings.json")`
- **THEN** it receives an immutable path value without reading the current directory or checking filesystem permission

#### Scenario: Normalize traversal lexically
- **WHEN** a program normalizes `Path("data/../config.json")`
- **THEN** the lexical result is `config.json`
- **AND** the operation makes no claim that the path exists or is authorized

#### Scenario: Canonicalize a path
- **WHEN** a program canonicalizes a path that resolves within its approved metadata scope or full read scope
- **THEN** it receives the canonical path in `Ok`
- **AND** a missing path, denied access, invalid path, or host failure is returned as a typed `Error`

#### Scenario: Lexical equality does not claim physical identity
- **WHEN** two lexical paths refer to the same filesystem object through links or alternate spellings
- **THEN** lexical equality follows only the documented target path rules
- **AND** `same_file` is the operation that determines physical identity
