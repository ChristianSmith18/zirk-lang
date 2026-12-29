## Purpose

Defines how typed decorator metadata becomes HTTP route registration, request parameter binding, response handling, and API documentation through Zirk's existing HTTP services.

## ADDED Requirements

### Requirement: Every accepted route is served
For each route declared in the reachable program, when the program uses the generated route table, compilation SHALL either register a handler that the server dispatches to or fail with a diagnostic. The diagnostic SHALL identify the route, the unsupported part, and the source location. Compilation SHALL NOT omit a route silently.

#### Scenario: No route needs a provider
- **WHEN** a program uses the generated route table and none of its routes depends on a provider
- **THEN** the table contains every declared route

#### Scenario: Program has no server
- **WHEN** a program declares routes and never uses the generated route table
- **THEN** its routes remain metadata and an unsupported signature is not an error

#### Scenario: Parameter type cannot be bound
- **WHEN** a route parameter has a type the binder does not support
- **THEN** `zirk check`, `zirk build`, and `zirk run` fail at that parameter and name the type

#### Scenario: Handler returns an unsupported type
- **WHEN** a route handler returns a type that cannot become an HTTP response
- **THEN** compilation fails at the handler and names the accepted return type

#### Scenario: Thrown error has no mapping
- **WHEN** a route handler declares an error without a public HTTP mapping
- **THEN** the route is still served and that error produces the documented bounded internal-error response

### Requirement: Server and API document describe the same routes
The server's route table and the output of `zirk openapi` SHALL be derived from the same resolved routes. A route present in one SHALL be present in the other unless `zirk openapi` fails with a diagnostic for that route.

#### Scenario: Program mixes function and method routes
- **WHEN** a program that declares routes on functions and on methods compiles
- **THEN** every path in the API document is dispatched by the server
- **AND** every generated route in the server appears in the API document

### Requirement: Method routes receive their instance from the provider graph
A route declared on an instance method SHALL be invoked on an instance of its class obtained from the static provider graph, following that provider's scope. If the class has no provider, compilation SHALL fail.

#### Scenario: Controller has a provider
- **WHEN** a class with a request-scoped provider declares a route on one of its methods
- **THEN** each matching request calls the method on the instance of that request

#### Scenario: Controller has no provider
- **WHEN** a class without a provider declares a route on an instance method
- **THEN** compilation fails at the route and explains that the class needs a provider
