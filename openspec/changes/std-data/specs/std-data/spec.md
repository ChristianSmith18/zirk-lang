## ADDED Requirements

### Requirement: Classes that are only data
A class with public fields and no constructor, or one that only declares them, SHALL be read from and written to JSON without implementing `JSONCodec`.

#### Scenario: A required field is missing
- **WHEN** a document lacks a field that has no default and cannot be null
- **THEN** reading it throws `JsonConversionError`

#### Scenario: An object without value
- **WHEN** a class without a constructor has a field of an object type without a value, and the program creates it with `X()`
- **THEN** the compiler reports the field

### Requirement: Every failure together
With `std.data`, creating an object that does not follow its rules SHALL throw one `ValidationError` with every failure. Each failure MUST have the path, the rule and the message, and MUST NOT have the value.

#### Scenario: Two fields fail
- **WHEN** an object is created with two fields that do not follow their rules
- **THEN** `issues()` has both, in the order of the fields

#### Scenario: A field of another object fails
- **WHEN** a document has an `address` whose `city` does not follow its rule
- **THEN** the path of the failure is `address.city`

#### Scenario: A field is assigned
- **WHEN** a value that does not follow the rules is assigned to a field
- **THEN** the assignment throws `ValidationError` and the field keeps its value

#### Scenario: A program without the library
- **WHEN** a program does not import `std.data`
- **THEN** its rules throw `InvalidArgumentError` with the text they had
