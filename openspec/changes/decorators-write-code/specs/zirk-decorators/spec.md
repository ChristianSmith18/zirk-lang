## ADDED Requirements

### Requirement: A decorator attaches values to its target

`target.attach(value)` SHALL keep a copy of `value`, an object of a class, together with the target of the decorator. It SHALL NOT change the target. The value SHALL be available only while the program is compiled.

#### Scenario: Attached by one decorator and read by another

- **WHEN** a decorator attaches an object of a class `Route` and the `program` block of another decorator calls `program.attached<Route>()`
- **THEN** the block receives that value and a description of the target

#### Scenario: Something that is not an object

- **WHEN** a decorator attaches a text
- **THEN** the compiler reports an error at that call

### Requirement: A decorator writes code for the whole program

A `program(name) { .. }` block in a `fn dec` SHALL run once, after every decorator, if that decorator was applied or a value that it asks for was attached. It SHALL be pure and bounded, as any decorator. It MAY add declarations, write the body of functions of its own package, and report errors at the place of a decorator or of a declaration.

#### Scenario: The body of a function

- **WHEN** a `program` block writes the body of a function of its package
- **THEN** every call to that function runs the code written

#### Scenario: A function that a package does not share

- **WHEN** a block of a package writes the body of a function without `share`
- **THEN** the compiler reports an error that says to write `share fn`

#### Scenario: Two blocks write the same function

- **WHEN** two `program` blocks write the body of one function
- **THEN** the compiler reports an error that names both decorators

#### Scenario: An error in the program

- **WHEN** a `program` block calls `program.error` with the `id` of something attached
- **THEN** the compiler reports the message at that decorator, and adds no code

### Requirement: Code is a value with the names of its file

`code { .. }` SHALL give a `Code`, and `$(value)` SHALL put a value in it. A `String`, an `Int64` or a `Boolean` SHALL be a literal. Each name in the block SHALL mean what it means in the file of the block, whatever other code it is put in.

#### Scenario: A text with quotes

- **WHEN** a block puts a text that has quotes, braces or a whole statement
- **THEN** the program has that text as a value, and no code from it

#### Scenario: A name that the program does not import

- **WHEN** a block of a package uses a class of that package that the program does not import
- **THEN** the code written compiles and uses that class

#### Scenario: The errors that a function declares

- **WHEN** a block reads `errors` of a function or a method
- **THEN** each one has its name and a reference that the code can use in a `catch`

### Requirement: Names give no authority

What written code does SHALL be done by the package of the decorator that wrote it, with the permissions of that package, whatever file its names come from. Code SHALL NOT have the names of a file of the standard library from outside of it.

#### Scenario: A package reads a file with the names of the program

- **WHEN** a block of a package writes code that reads a file, and that package has no permission for it
- **THEN** the read is refused and the message names that package

#### Scenario: A `code` block of another package

- **WHEN** a block puts in its code a `code` block that a function of another package gave
- **THEN** the code is refused with an error that names that package

#### Scenario: The body of a function with rules or a wrapper

- **WHEN** a block writes the body of a function whose parameters have rules, or that a decorator wraps
- **THEN** it is refused, and no rule and no wrapper is lost

#### Scenario: The default value of a parameter

- **WHEN** a block puts the `default_value` of a parameter in the code that it writes
- **THEN** the value is made by the package that declares the parameter, with the names of its file, and what the code does with it is done by the package of the decorator

### Requirement: A decorator knows what the program declares

A block SHALL receive, with `program.classes()` and `program.enums()`, the classes and enums of the program and of its packages, and the name and version of the project. A class SHALL say its constructors, fields, methods and contracts, whether it is only data, and what a document has of each field after every decorator of the field ran. A type SHALL say the types between its `<` and `>`, at any depth.

#### Scenario: A field that a document does not show

- **WHEN** a field has `@InputOnly` and a block reads its `document`
- **THEN** `is_written` is `false`, from `program.classes()` and from the target of a decorator of the field

### Requirement: The base is loaded only when it is used

`Code` and `Program` SHALL be in `std.decorators`. A program that does not import it, and whose packages do not either, SHALL NOT load it.

#### Scenario: A `code` block without the import

- **WHEN** a file has a `code` block and does not import `Code`
- **THEN** the compiler reports an error that says which import to write
