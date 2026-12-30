## ADDED Requirements

### Requirement: Wrapper cost depends on how next is used
A wrapper SHALL allocate a callable value for `next` only when `next` escapes the wrapper body by being stored, returned, passed as a value, or captured by a closure. Direct calls to `next`, whether conditional, repeated, or with their result stored, SHALL NOT allocate because of the wrapper. This SHALL NOT change evaluation order, errors, effects, or diagnostics.

#### Scenario: Wrapper branches before calling next
- **WHEN** an `Around` wrapper returns early under a condition and otherwise calls `next` directly
- **THEN** a call to the decorated function allocates no more managed objects than the same logic written by hand

#### Scenario: Wrapper repeats next
- **WHEN** an `Around` wrapper calls `next` again after a caught error
- **THEN** each attempt runs the target once and the wrapper allocates no callable value

#### Scenario: Wrapper only forwards
- **WHEN** a release build contains an `Around` wrapper that only returns the forwarded call
- **THEN** the generated code for the target is equivalent to the undecorated function

#### Scenario: Next escapes
- **WHEN** a wrapper stores `next` in a value that outlives the call
- **THEN** the program keeps its current behavior and may allocate a callable value

### Requirement: Calls to generated methods are checked like any other call
A call to a method added by a decorator SHALL be checked for argument count, labels, and types with ordinary diagnostics. An invalid call SHALL NOT terminate the compiler abnormally.

#### Scenario: Generated method is called correctly
- **WHEN** a decorator adds a method to a class and a function stores the result of calling it
- **THEN** the program compiles and runs with the same output natively and interpreted

#### Scenario: Generated method is called without an argument
- **WHEN** a decorator adds a method that requires one argument and the program calls it with none
- **THEN** compilation fails with the ordinary missing-argument diagnostic at the call and names the decorator that generated the method

### Requirement: A wrapper forwards the received arguments
Inside an `Around` arm, `next(...)` SHALL call `next` with every argument the target received, in order, with defaults already applied and variadic arguments kept. It SHALL work for any target signature, including none, generic, and variadic parameters. It SHALL be rejected anywhere other than as the whole argument list of a call to `next`. `next()` SHALL keep its current meaning, a call without arguments.

#### Scenario: One decorator wraps two signatures
- **WHEN** the same decorator uses `next(...)` on a function without parameters and on one with two parameters
- **THEN** both programs compile and each target receives its own arguments

#### Scenario: Form is used outside next
- **WHEN** code writes `other(...)` for a function that is not `next`
- **THEN** compilation fails at that call and explains where the form is allowed

### Requirement: A class decorator reads the decorators of its own members
A decorator applied to a class SHALL be able to read, for each member declared in that class, the resolved identity and evaluated arguments of the decorators applied to it. It SHALL NOT read the decorators or members of any other declaration. The expansion cache key of the class SHALL include this information.

#### Scenario: Controller reads its routes
- **WHEN** a class decorator iterates over its members and one member has a decorator with a path argument
- **THEN** the class decorator obtains the identity of that decorator and the evaluated path

#### Scenario: Member decorator is imported under another name
- **WHEN** the member's decorator was imported with an alias
- **THEN** the class decorator sees the same identity as without the alias

#### Scenario: Another class changes
- **WHEN** the decorators of a different class change
- **THEN** the expansion of this class is not recomputed for that reason
