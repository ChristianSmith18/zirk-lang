## ADDED Requirements

### Requirement: Members through an abstract class

A method called, or a field read or written, through an abstract class SHALL be the one that the class of the object declares, whatever else that class adopts or extends.

#### Scenario: Several abstract classes

- **WHEN** a class implements two abstract classes and extends another class
- **THEN** each abstract class reaches its own methods and fields

### Requirement: Caught errors as their base types

An error caught by its own class SHALL be accepted where any type that it implements, directly or not, is expected.

#### Scenario: Error of the library

- **WHEN** a `JsonConversionError` that was caught is given to a `Throwable?` parameter
- **THEN** the program compiles

### Requirement: Atomic values in static fields

Changing an `Atomic` through a static field SHALL be an error, because the field holds no state.

#### Scenario: Store

- **WHEN** a program calls `store` on a static `Atomic`
- **THEN** it does not compile
