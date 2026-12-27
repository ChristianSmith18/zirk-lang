## ADDED Requirements

### Requirement: Bidirectional controls are rejected in source

The lexer SHALL reject the characters U+202A to U+202E, U+2066 to U+2069, U+200E, U+200F, and U+061C anywhere in a source file, including comments, strings, characters, and regular expressions. The diagnostic SHALL name the code point and its position. The same characters written as escapes SHALL remain valid.

#### Scenario: Comment contains an override
- **WHEN** a comment contains U+202E
- **THEN** compilation fails and the diagnostic shows `U+202E` and its location

#### Scenario: Escaped control in a string
- **WHEN** a string contains `\u{202E}` written as an escape
- **THEN** the program compiles and the string holds that character

### Requirement: Mixed-script identifiers are reported

The compiler SHALL warn when one identifier combines letters of Latin, Greek, or Cyrillic scripts, and when two identifiers visible in the same scope differ only by confusable characters. Identifiers written in a single script SHALL NOT produce this warning.

#### Scenario: Look-alike variables
- **WHEN** a scope declares two variables whose names differ only in a Cyrillic letter that resembles a Latin one
- **THEN** the compiler warns and identifies both declarations

#### Scenario: Single-script identifier
- **WHEN** an identifier is written entirely in Cyrillic
- **THEN** no mixed-script warning is produced
