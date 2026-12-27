## ADDED Requirements

### Requirement: Native code in packages requires declared and consented authority

A package that declares or calls an `extern` function SHALL list `native.call` in its `requires` block; otherwise compilation SHALL fail and identify the package and declaration. The first native call that code of a dependency performs SHALL be checked against consent for `native.call` bound to that package, before control reaches native code. A denied call SHALL raise a catchable `PermissionDeniedError`. Native code declared by the application itself SHALL be reported by inspection and SHALL NOT require consent. Reaching native code through a callable value, a closure, a generic, or a re-export SHALL NOT avoid the check.

#### Scenario: Package omits the declaration
- **WHEN** a dependency declares an `extern` function and its manifest does not require `native.call`
- **THEN** compilation fails naming the package, the function, and the missing capability

#### Scenario: Unapproved dependency calls native code
- **WHEN** a dependency that declares `native.call` reaches its first native call without saved consent in a non-interactive process
- **THEN** the native function is not executed and `PermissionDeniedError` is raised

#### Scenario: Application calls its own native function
- **WHEN** application code calls an `extern` function that the application declares
- **THEN** the call runs without a prompt
- **AND** permission inspection lists the application's native functions

### Requirement: Raw memory operations of a package need native authority

A package that forms, moves, casts, reads, writes, or slices a `Pointer<T>` SHALL list `native.call` in its `requires` block; otherwise compilation SHALL fail and identify the package and operation. Each such operation of a dependency SHALL be checked against consent for `native.call` bound to that package before it runs, and a denied operation SHALL raise a catchable `PermissionDeniedError`. A precompiled package that contains such an operation SHALL be refused. Reaching the operation through a type alias, a generic, a closure, a decorator, or an inherited method SHALL NOT avoid the check.

#### Scenario: Package omits the declaration
- **WHEN** a dependency uses `Pointer.from` and its manifest does not require `native.call`
- **THEN** compilation fails naming the package, the operation, and the missing capability

#### Scenario: Unapproved dependency accesses memory
- **WHEN** a dependency that declares `native.call` reaches a pointer operation without saved consent in a non-interactive process
- **THEN** the operation does not run and `PermissionDeniedError` is raised

#### Scenario: Precompiled package contains a pointer operation
- **WHEN** an application depends on a precompiled package that contains one
- **THEN** the build refuses it, with or without `native.call`

### Requirement: Precompiled IR is checked as untrusted input

A precompiled module SHALL be refused if a function holds or operates on a raw pointer or native slice at any depth, if an extern does not have the signature of the compiler's runtime symbol or of the dependency function it links to, or if a call passes other types than its target declares. A change of an object's class in such a module SHALL be verified at run time, a `Dynamic` value SHALL be read only as the type it holds, and the collector roots of each function SHALL be derived when the module is loaded.

#### Scenario: Runtime symbol with another signature
- **WHEN** a precompiled module declares a runtime symbol with parameter types other than the compiler's
- **THEN** loading the package fails

### Requirement: Dependency code keeps its package's authority

Code that a dependency wrote SHALL run with that package's requester wherever the compiler places it, including decorator wrappers and generated members, trait defaults, inherited field initializers, and generated codecs. Trait default bodies, and the parameter defaults of a signature without a body, SHALL be checked like any other code, so no operation escapes its declaration or consent by being written there. A function of the application that a dependency calls runs as the application. An `extern` declaration SHALL NOT take a name that begins with `zirk_`, which is reserved for the runtime.

#### Scenario: Wrapper reads in an application function
- **WHEN** a decorator of a dependency reads a resource from a wrapper around an application function
- **THEN** the read is decided with the dependency's consent

### Requirement: Consent is bound to its requester

Every saved scope SHALL record the identity of the requester it was approved for, and a protected operation SHALL match an approval only when capability, resource, and requester all match. Consent given to the application SHALL NOT authorize a dependency, and consent given to one dependency SHALL NOT authorize another. A saved approval that does not identify its requester SHALL grant nothing.

#### Scenario: Dependency reuses an application resource
- **WHEN** the application has consent to read one environment variable and a dependency reads the same variable
- **THEN** the dependency's request is decided separately and the prompt names the dependency

#### Scenario: Approval without a requester
- **WHEN** an approval record created before requesters were stored is loaded
- **THEN** it grants nothing and the next protected operation asks again

### Requirement: Permission text cannot be forged by a resource

Prompts, warnings, history, and inspection SHALL render control characters, line separators, and bidirectional controls of any program-supplied or package-supplied text in a visible escaped form. Each displayed field SHALL occupy only its own line.

#### Scenario: Resource contains a line break
- **WHEN** a requested path contains a line break followed by text shaped like another field
- **THEN** the prompt shows the path on one line with the line break escaped

### Requirement: Native code is visible in inspection and diff

`zirk permissions inspect` SHALL list each package that contains native declarations with its functions, and `zirk permissions diff` SHALL report native declarations that were added or removed.

#### Scenario: Dependency update adds native code
- **WHEN** a dependency version adds an `extern` declaration
- **THEN** `zirk permissions diff` reports the package and the new native function

## MODIFIED Requirements

### Requirement: One finite capability vocabulary covers project requirements

The manifest SHALL expose one `requires` block for capability declarations and SHALL reject separate permission, compile-permission, environment, or phase-specific blocks. The initial finite capability vocabulary SHALL be exactly `filesystem.read`, `filesystem.write`, `network.connect`, `network.listen`, `network.udp.send`, `network.udp.listen`, `network.local.connect`, `network.local.listen`, `network.inspect_interfaces`, `environment.read`, `environment.list_names`, `secrets.read`, `process.execute`, `process.shell`, and `native.call`. Concrete resource scopes SHALL be supplied and checked at the protected operation and SHALL NOT silently imply another operation or broader resource.

#### Scenario: Manifest uses the unified block
- **WHEN** an application or package declares a supported capability in `requires`
- **THEN** the parser records the capability identifier and source span in the common requirement tree

#### Scenario: Legacy permission block is present
- **WHEN** `.zkinit` contains `permissions`, `compile_permissions`, or `during`
- **THEN** validation reports the removed syntax and directs the user to the unified `requires` form

#### Scenario: Unknown capability is declared
- **WHEN** a manifest uses a capability identifier outside the initial finite vocabulary
- **THEN** validation rejects it and lists the supported identifiers
