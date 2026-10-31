## MODIFIED Requirements

### Requirement: Decorator applications are ordered syntax
The grammar SHALL recognize `@Name` and `@Name(arguments)` applications before supported declarations and parameters, preserving exact top-to-bottom source order and application spans. It SHALL attach applications to class declarations, class attributes, top-level functions, class methods, and function, method, and initialization parameters without confusing `#` member markers with decorators. Parse recovery SHALL retain enough target and application spans to issue a targeted diagnostic when an application is malformed or appears on an unsupported declaration.

#### Scenario: Multiple applications decorate a method
- **WHEN** `@Authorized() @Cached(5.minutes) fn report(): Report { ... }` is parsed across one or multiple lines
- **THEN** both applications are attached to the method in source order with independent spans

#### Scenario: Each supported declaration target retains its application
- **WHEN** decorators appear on a class, one of its attributes, a top-level function, a method, and a parameter
- **THEN** the syntax tree attaches each ordered application to the matching declaration or parameter node with an exact source span

#### Scenario: Initialization parameter application is preserved
- **WHEN** a decorator appears on a promoted or ordinary initialization parameter
- **THEN** the syntax tree records it on that parameter and preserves its position and source span

#### Scenario: Member marker remains separate
- **WHEN** `#override` and `@Authorized()` both occur in the relevant class-member region
- **THEN** the parser records the marker and decorator in their distinct syntactic forms and does not resolve the marker as a decorator

#### Scenario: Malformed application recovers at the declaration
- **WHEN** an application has malformed arguments or is attached to an unsupported declaration
- **THEN** parsing emits a targeted diagnostic and recovers at the next declaration without losing unrelated declarations
