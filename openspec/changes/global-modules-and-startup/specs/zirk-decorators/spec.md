## ADDED Requirements

### Requirement: Global modules

Every module SHALL receive the exports of a `route_group` whose `global` is true, once any module imports it. A provider of the module or of its imports SHALL come before a global one for the same contract.

#### Scenario: Module without the import

- **WHEN** a class receives a provider that only a global module exports
- **THEN** the program compiles and both modules use the same object

#### Scenario: Replaced contract

- **WHEN** a module lists its own class for a contract that a global module also offers
- **THEN** its classes receive the one of the module

#### Scenario: Private provider

- **WHEN** a class of another module receives a provider that the global module does not export
- **THEN** the program does not compile

### Requirement: Start of an application

`HTTPModule.create` SHALL tell its observer about each module, before its classes, and about each application object, before and after its constructor. A constructor that throws SHALL reach the caller as an `HTTPModuleError` that names the class and its module and keeps the original error as its cause.

#### Scenario: Order

- **WHEN** a module imports another
- **THEN** the imported module and its objects are announced first

#### Scenario: Object that fails

- **WHEN** the constructor of a service throws
- **THEN** the message of the error names the service, its module and the original message
