## ADDED Requirements

### Requirement: Position queries are available without an editor

The compiler SHALL answer, for a source position given as a one-based line and a one-based column counted in Unicode characters, the symbol's name and kind, its type or signature, its documentation, and the location of its definition. The answer SHALL come from the same semantic information the language server uses. Positions in the answer SHALL use the same convention as diagnostics.

#### Scenario: Imported function
- **WHEN** a position on a call to an imported function is queried
- **THEN** the answer contains its signature and the file, line, and column of its declaration

#### Scenario: Text with non-ASCII characters before the position
- **WHEN** the queried line has accented letters or emoji before the symbol
- **THEN** the column that a diagnostic would report for that symbol finds that symbol

#### Scenario: File with an unrelated error
- **WHEN** the file has a type error elsewhere and the queried symbol was resolved
- **THEN** the answer describes the symbol and also lists the diagnostics

#### Scenario: Nothing at the position
- **WHEN** the position is on white space, a comment, or beyond the end of the file
- **THEN** the answer states that there is no symbol and invents nothing

### Requirement: Public API listing

The compiler SHALL list the public declarations of a source file, a project, or a bundled standard-library package, with full signatures, public members, documentation, and declaration locations, in a deterministic order. Private declarations SHALL NOT appear.

#### Scenario: Standard-library package
- **WHEN** the API of `std.path` is requested outside any project
- **THEN** its exported declarations are listed with signatures

#### Scenario: Private helper
- **WHEN** a file declares one shared and one unshared function
- **THEN** only the shared function is listed
