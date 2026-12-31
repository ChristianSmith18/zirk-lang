## ADDED Requirements

### Requirement: `Class<T>` names a class that satisfies `T`

Where `Class<T>` is expected, the name of a visible class without type parameters SHALL be accepted as a value when that class is `T`, extends it, or implements it. Any other class SHALL be a compile-time error that names the class and `T`. The value SHALL be usable as a decorator argument, an argument, a field, and an operand of `==` and `!=`; two values SHALL be equal exactly when they name the same class.

#### Scenario: Class that satisfies the contract

- **WHEN** `fn dec Guards(...guards: Class<Guard>)` is applied as `@Guards(LoginGuard)` and `LoginGuard` implements `Guard`
- **THEN** the program compiles and other decorators can read `LoginGuard` among the arguments

#### Scenario: Class that does not

- **WHEN** `@Guards(ItemsService)` is written and `ItemsService` does not implement `Guard`
- **THEN** compilation fails at `ItemsService`

### Requirement: Class values are not reflection

The language SHALL NOT offer a way to obtain a `Class<T>` from text, to list the classes of a program, or to create an object from a `Class<T>` at run time.

#### Scenario: Creating from a class value

- **WHEN** a function calls its parameter `kind: Class<Guard>` as a constructor
- **THEN** compilation fails and suggests naming the class
