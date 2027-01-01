## ADDED Requirements

### Requirement: Unreachable functions are not generated

The compiler SHALL leave out of the generated code the functions that the program cannot reach from its entry point. The behavior of the program SHALL not change.

#### Scenario: A library used in part

- **WHEN** a program uses one function of a standard module
- **THEN** the object of the program does not contain the functions of that module it cannot reach

### Requirement: Generated code is reused only when its input is the same

A development build SHALL reuse generated code only when the complete input of the code generator, the target, the options, and the compiler are the same, and the stored content is intact. Otherwise it SHALL generate the code again.

#### Scenario: A change in one file

- **WHEN** the body of a function changes and nothing else does
- **THEN** only the code of its group is generated again, and the program behaves as after a full build

#### Scenario: Damaged stored code

- **WHEN** stored code does not match its digest
- **THEN** it is ignored and generated again
