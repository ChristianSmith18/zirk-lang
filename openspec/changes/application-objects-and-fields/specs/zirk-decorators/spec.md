## ADDED Requirements

### Requirement: Applications of a module

`HTTPModule.create(module)` SHALL create the application providers of a module once. `routes()` SHALL return its routes, and `step(class)` SHALL return a step that runs the injected class with the scope of its provider and with the same application providers. The steps and the route of one request SHALL receive the same `request` objects. A class that is not a step the main module can receive SHALL throw `InvalidArgumentError`.

#### Scenario: One application

- **WHEN** a guard given by `step` and a controller receive the same `application` provider
- **THEN** both use the same object

#### Scenario: A step of each request

- **WHEN** the class has the scope `request`
- **THEN** each request creates its own object and closes it at the end

#### Scenario: Shared request

- **WHEN** a guard of the application writes in a `request` service
- **THEN** the controller receives the same service

#### Scenario: Class out of reach

- **WHEN** the main module neither lists the class nor imports a module that exports it
- **THEN** `step` throws an error that names the class

### Requirement: Fields initialized by a function

`builder.initialize_field` SHALL make every constructor of the class store the result of a function in a non-static field. A null result SHALL keep the value that the field declares. A function that throws SHALL make the constructor throw the same errors.

#### Scenario: Typed values

- **WHEN** a decorator initializes an `Int32` and a `String` field with a generic helper
- **THEN** the helper receives the type of each field

#### Scenario: Private helper of a package

- **WHEN** the decorator belongs to a package and names a function that the package does not share
- **THEN** a program that uses the decorator compiles without importing the function

#### Scenario: Missing value

- **WHEN** the helper throws
- **THEN** the constructor throws that error

#### Scenario: Field with a value

- **WHEN** the function returns null and the field declares a value
- **THEN** the field keeps that value

#### Scenario: Wrong field

- **WHEN** the field does not exist or is static
- **THEN** the program does not compile

### Requirement: Numeric rules on fields

`builder.require_at_least` and `builder.require_at_most` SHALL apply to non-static numeric fields, in the constructor, in every later assignment, and in a generated `JSONCodec`.

#### Scenario: Increment

- **WHEN** `this.count++` passes the maximum
- **THEN** it throws `InvalidArgumentError` and the field keeps its value

### Requirement: Variadic decorator parameters

The body of a decorator SHALL read a variadic parameter as a list, also when it holds classes.

#### Scenario: List of classes

- **WHEN** `@Guards(Login, Office)` applies `fn dec Guards(...guards: Class<Guard>)`
- **THEN** its body reads the name of each class

### Requirement: Names of the application and of the libraries

A class SHALL hide the built-in `Timer` only in its own file and in the files that import it.

#### Scenario: Application with a Timer

- **WHEN** a program that imports `std.http` declares its own class `Timer`
- **THEN** both the class and the library work

### Requirement: Order of declarations in type arguments

A class SHALL be accepted as a type argument of a contract wherever in the file it is declared.

#### Scenario: Error declared later

- **WHEN** `implements Resource<Failure>` comes before `class Failure implements Error`
- **THEN** the program compiles
