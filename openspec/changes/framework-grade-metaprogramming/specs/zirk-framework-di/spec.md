## Purpose

Defines static dependency graphs and typed factories for framework providers, so applications can use dependency injection without runtime reflection or string-named member lookup.

## ADDED Requirements

### Requirement: Provider dependencies are declared with typed tokens
Framework provider descriptors SHALL identify provider tokens, implementation declarations, constructor or factory dependencies, and explicit qualifiers using checked types and declaration references. Parameter injection metadata SHALL bind only compatible declared parameters.

#### Scenario: Constructor dependencies resolve
- **WHEN** a provider's initialization parameters declare dependencies with unique visible providers
- **THEN** the compiler produces a typed construction plan that passes those providers to the declared parameters

#### Scenario: A dependency token is missing or ambiguous
- **WHEN** a provider dependency has no matching provider or multiple equally qualified providers
- **THEN** compilation fails before application startup and identifies the dependency and candidate providers

### Requirement: Dependency graphs are checked before startup
The framework graph SHALL be resolved from reachable package metadata before runtime startup. Unresolved package identity, inaccessible providers, incompatible generic arguments, and direct or indirect dependency cycles SHALL produce a compile-time diagnostic containing the complete dependency path. Cycles SHALL NOT be resolved by implicit runtime lookup.

#### Scenario: A provider cycle exists
- **WHEN** provider A depends on B and B depends on A directly or through other providers
- **THEN** compilation reports the complete cycle and does not emit a partial factory graph

#### Scenario: A dependency crosses a package boundary
- **WHEN** a consumer requests a provider that the dependency package does not export
- **THEN** graph construction fails without exposing the package's private declarations

### Requirement: Factories are generated as ordinary typed calls
The resolved graph SHALL be materialized as statically checked factories and registration data. Runtime dependency resolution SHALL NOT enumerate class members, inspect decorator applications, invoke declarations by string name, or bypass ordinary visibility and effect rules.

#### Scenario: A generated factory constructs a service
- **WHEN** a resolved provider graph is instantiated
- **THEN** each generated factory calls the provider's checked constructor or declared factory and passes values of the exact parameter types

#### Scenario: A provider declares runtime effects
- **WHEN** constructing a provider performs an effectful operation
- **THEN** that effect remains visible to the caller and is governed by the normal project policy

### Requirement: Provider scopes cannot outlive their dependencies
The DI contract SHALL use an explicit container per application; no provider instance SHALL be stored in process-global state. Application instances SHALL be cached once per application container, request instances once per request context, and transient instances constructed for every generated resolution. A longer-lived provider SHALL NOT retain a shorter-lived dependency: application providers may depend only on application providers, request providers may depend on application or request providers, and transient providers may depend on application or transient providers. Request-scoped values SHALL be released when the owning request ends or is cancelled; application-scoped resources SHALL close in reverse successful construction order during shutdown. Cleanup failures SHALL preserve the primary failure and attach secondary cleanup failures using normal Zirk error semantics.

#### Scenario: An application provider captures a request provider
- **WHEN** an application-scoped provider depends directly or transitively on a request-scoped provider
- **THEN** graph validation rejects the scope mismatch before startup

#### Scenario: A provider captures a shorter-lived scope
- **WHEN** an application provider depends on a request or transient provider, a request provider depends on a transient provider, or a transient provider depends on a request provider
- **THEN** graph validation rejects the scope mismatch and identifies both declarations

#### Scenario: Applications resolve independent provider graphs
- **WHEN** two application containers resolve the same generated application provider
- **THEN** each container owns and caches its own instance without process-global sharing

#### Scenario: A request is cancelled
- **WHEN** an HTTP request scope is cancelled while its handler uses request-scoped providers
- **THEN** the framework cancels owned work and closes each created request resource exactly once

#### Scenario: Provider initialization fails partway through startup
- **WHEN** provider creation fails after earlier providers were created
- **THEN** already-created resources close in reverse construction order and the original failure remains primary
