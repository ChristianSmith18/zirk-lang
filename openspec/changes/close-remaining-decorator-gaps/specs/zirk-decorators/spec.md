## ADDED Requirements

### Requirement: Parameter decorators execute in every documented parameter context

Parameter decorators SHALL be applied to parameters of functions, methods, lambdas, and class initialization routines wherever the language accepts decorators. Generated validation or augmentation SHALL execute at the corresponding binding or initialization boundary, preserve the parameter's declared type and callable contract, and pass ordinary effect and error checking. A context that cannot support a declared operation SHALL produce a stable diagnostic linked to the application and SHALL NOT silently omit the decorator.

#### Scenario: Function and method parameters are validated
- **WHEN** a parameter validator decorates a function parameter or a concrete method parameter
- **THEN** invalid values fail at invocation with the declared validation error and valid values reach the original body

#### Scenario: Lambda parameter validation is checked and executable
- **WHEN** a parameter validator decorates a lambda parameter
- **THEN** the lambda retains its callable type and validation executes before its body in every supported execution engine

#### Scenario: Initialization parameter validation precedes field assignment
- **WHEN** a parameter validator decorates a class initialization parameter assigned to a field
- **THEN** invalid input is rejected before the field receives the value and valid input is assigned normally

#### Scenario: Unsupported parameter operation is diagnosed
- **WHEN** an operation cannot be applied to a particular parameter context
- **THEN** compilation reports the unsupported context at the decorator application and emits no partially expanded program

### Requirement: Decorator support is verified by a target and backend conformance matrix

The project SHALL maintain a versioned support matrix that identifies, for each documented target, phase, repeatable form, parameter context, diagnostic surface, and package-import path, whether it is supported, unsupported, or not applicable in the parser/checker, native backend, interpreter, and browser compiler. Every supported or explicitly unsupported row SHALL reference focused positive or negative evidence. A backend SHALL NOT silently ignore a decorator that the matrix marks unsupported; it SHALL return a stable capability diagnostic. Completion status SHALL remain partial while a required row lacks passing evidence.

#### Scenario: Supported row has passing cross-engine evidence
- **WHEN** a matrix row declares a decorator behavior supported by native, interpreter, and browser execution
- **THEN** focused fixtures demonstrate the same observable result or error contract in each listed engine

#### Scenario: Unsupported browser row fails explicitly
- **WHEN** a program uses a decorator feature excluded from browser execution
- **THEN** browser compilation reports the row's stable capability diagnostic and does not erase or skip the decorator

#### Scenario: Matrix contains an unverified row
- **WHEN** any required matrix row has no passing evidence or stable exclusion
- **THEN** public implementation status identifies the feature as partial and names that row

