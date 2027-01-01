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

### Requirement: Rules of the library
`std.data::validate` SHALL have rules for text, numbers, dates and collections. Every rule MUST accept `message`, which replaces its message, and `each`, which applies it to each element. A null value MUST follow every rule.

#### Scenario: A rule for each element
- **WHEN** a list with `@Length(2, each: true)` has a second element with one character
- **THEN** the failure has the path `tags[1]`

#### Scenario: A type that the rule does not accept
- **WHEN** a program puts a rule for text on a number
- **THEN** the compiler reports it

#### Scenario: A rule of the program
- **WHEN** `@Validate` names a class whose `check` returns a text
- **THEN** the failure has that text as its message

#### Scenario: A rule on the class
- **WHEN** `@Validate` is on a class and each of its fields follows its rules
- **THEN** the rule receives the whole object

#### Scenario: Checking on request
- **WHEN** a list with a maximum length receives one element too many and the program calls `validate.check`
- **THEN** it returns the failure

### Requirement: Transformation
`std.data::transform` SHALL read and write objects as JSON following the decorators of their class. Values MUST be transformed before they are validated.

#### Scenario: A password
- **WHEN** a class has an `@InputOnly` field
- **THEN** the field is read, and does not appear in its JSON, in its ordinary object or when the object is shown as text

#### Scenario: A field that is only written
- **WHEN** a document has a value for an `@OutputOnly` field
- **THEN** the object keeps the default value

#### Scenario: A field that is not defined
- **WHEN** a document has a field that a `@Strict` class does not define
- **THEN** reading fails with its name as the path

#### Scenario: Another name
- **WHEN** a field with `@Name("birth_year")` does not follow its rule
- **THEN** the path of the failure is `birth_year`
