## ADDED Requirements

### Requirement: Packages export decorators
A package SHALL be able to export a decorator declared with `share fn dec`. A consumer SHALL import it with the ordinary import syntax and use it on its own declarations, whether the package is resolved from source or from a `.zpkg` artifact. Names used inside the decorator SHALL resolve in the package that declares it, and unshared helpers SHALL remain inaccessible to the consumer.

#### Scenario: Decorator comes from a source package
- **WHEN** an application imports a shared decorator from a `path` dependency and applies it to a function
- **THEN** the program behaves as if the decorator were declared in the application

#### Scenario: Decorator comes from an artifact
- **WHEN** the same package is installed as a `.zpkg` without its source
- **THEN** the application compiles and behaves identically

#### Scenario: Decorator is not shared
- **WHEN** an application imports a decorator that its package does not share
- **THEN** compilation fails and states that the decorator is not public

### Requirement: Imported decorators are verified by the consumer
The consumer's compiler SHALL validate the format version and integrity of an imported decorator, repeat the purity check, and apply its own expansion limits. It SHALL NOT rely on claims made by the package. Diagnostics SHALL identify the package and version of the decorator.

#### Scenario: Artifact contains a decorator with a host effect
- **WHEN** an artifact carries a decorator that attempts to read a file during expansion
- **THEN** compilation rejects it before the effect occurs and names the package and version

#### Scenario: Decorator format is unknown
- **WHEN** an artifact uses a decorator format version the compiler does not support
- **THEN** compilation fails and asks for the package to be rebuilt or the compiler updated
