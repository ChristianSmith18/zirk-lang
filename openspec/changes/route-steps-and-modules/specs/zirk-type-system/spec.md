## ADDED Requirements

### Requirement: A match can end a function

A `match` statement that covers every case and whose branches all return or throw SHALL satisfy the requirement that every path of a function returns a value.

#### Scenario: Result with two endings

- **WHEN** a function ends in a `match` that returns for `Ok` and throws for `Error`
- **THEN** the program compiles without a `return` after it

### Requirement: Class values of an open type

`Class<Object>` SHALL accept the name of any class that can be a value. A value of `Class<Object>`, or of `Class<T>` whose `T` is a type parameter, SHALL be comparable with a value that names any class.

#### Scenario: List of unrelated classes

- **WHEN** a parameter of type `Array<Class<Object>>` receives `[Store, Clock]`
- **THEN** the program compiles

#### Scenario: Generic comparison

- **WHEN** a function with a parameter `kind: Class<T>` evaluates `kind == AppModule`
- **THEN** it compiles, and is true only when `kind` names `AppModule`
