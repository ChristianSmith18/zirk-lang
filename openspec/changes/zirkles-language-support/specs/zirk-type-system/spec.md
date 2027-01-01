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

### Requirement: A class hides a provided name only where it can be named

`App`, `Concurrent`, `Global`, `Parallel`, `Thread` and `application` SHALL name what the language provides in every file, except where a value, a class declared in that file or a class that the file imports has the same name.

#### Scenario: Framework with a class called `App`

- **WHEN** a program uses a package that shares a class `App`, and one of its files that does not import that class calls `App.set_shutdown_grace(20s)`
- **THEN** the call sets the shutdown grace of the program

### Requirement: A thread in a function value protects what the value receives

When a task may run a function value, what a call to an unknown function value is given SHALL be treated as read by a thread only if a thread started by some function value, or by what it calls, reads a value that the function value receives.

#### Scenario: Route that computes on several threads

- **WHEN** one route uses `.parallel` on a list that it makes and another route changes a service
- **THEN** the program compiles

#### Scenario: Thread that reads what it is given

- **WHEN** a function value starts a thread that reads its parameter, and a task writes the value given to it
- **THEN** compilation fails with E0430
