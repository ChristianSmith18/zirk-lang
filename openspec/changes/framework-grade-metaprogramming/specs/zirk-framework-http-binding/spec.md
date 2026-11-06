## Purpose

Defines how typed decorator metadata becomes HTTP route registration, request parameter binding, response handling, and API documentation through Zirk's existing HTTP services.

## ADDED Requirements

### Requirement: Routes use checked handler references and explicit metadata
Framework route declarations SHALL produce typed route descriptors containing the HTTP method, normalized path pattern, handler reference, response contract, and explicitly declared route options. Route metadata SHALL be aggregated before the server begins accepting requests. Duplicate method/path registrations SHALL fail with both source origins.

The generated static table SHALL register through `HTTPRouter.register_route_table` before server start. Batch registration SHALL validate every method, path, duplicate, and ambiguity before mutating the router, then enter the same managed handler list and dispatch path as handwritten routes. It SHALL retain direct typed handler references and perform no runtime decorator scan or string-based callable lookup.

#### Scenario: A route handler is registered
- **WHEN** a method or function declares one valid route
- **THEN** the generated registry contains its typed callable reference and route configuration
- **AND** the existing HTTP router dispatches matching requests to that handler

#### Scenario: Routes conflict
- **WHEN** two descriptors register the same method and normalized route pattern without an explicit supported disambiguation
- **THEN** the build fails before listening and identifies both routes

### Requirement: Request sources bind to declared parameter types
Route parameter descriptors SHALL support path, query, header, cookie, JSON body, and dependency sources. Binding SHALL preserve parameter order, labels, nullability, defaults, and generic type constraints. The closed v1 validator set SHALL include `required`, `non_empty`, `min:<integer>`, `max:<integer>`, `min_length:<count>`, and `max_length:<count>`; it SHALL reject unknown, duplicate, type-incompatible, or contradictory validators. Parsing, conversion, requiredness, and declared validators SHALL complete before handler invocation; unsupported conversions SHALL fail closed.

The native v1 scalar binder SHALL accept at most 16 KiB of query text, 128 query fields, 8 KiB per cookie header, 128 cookie pairs, 8 KiB per bound scalar, and 1 MiB per JSON body. Query/form escapes and JSON syntax SHALL be validated; repeated values for a single-valued binding SHALL be rejected. JSON bodies SHALL have exactly one `application/json` or `application/*+json` content type. Missing, duplicate, malformed, and invalid values SHALL map to a bounded 400 response, size failures to 413, and unsupported conversions or media types to 415. Errors SHALL identify the parameter when known and SHALL never include raw request values.

#### Scenario: A path parameter converts to an integer
- **WHEN** a request matches `/users/{id}` and the declared `id` parameter has a supported integer type
- **THEN** the router converts the path value and calls the handler with the typed value

#### Scenario: A request field is absent or malformed
- **WHEN** a required query, header, cookie, or body value is missing or cannot be converted
- **THEN** the server returns a bounded typed client error without invoking the handler

#### Scenario: A body is decoded through a declared codec
- **WHEN** a route binds a JSON body to a type with a checked `JSONCodec<T>`
- **THEN** decoding and validation complete before handler invocation and decoding errors do not expose partial values

#### Scenario: A route declares an unsupported validator
- **WHEN** a route parameter uses an unknown validator, a numeric bound on a non-numeric type, or contradictory bounds
- **THEN** metadata validation fails before route generation with the parameter and validator source locations

### Requirement: Route execution preserves request lifecycle and error boundaries
Generated route execution SHALL use the existing HTTP server's bounded request scope, cancellation, middleware order, body limits, permissions, and cleanup rules. Framework guards and interceptors SHALL have explicit deterministic stages; handler errors SHALL be mapped only by declared typed mappings and SHALL NOT reveal internal error details by default.

The fixed stages SHALL be route match, request-scope open, dependency resolution, guards, parameter binding, validation, interceptor entry, handler, interceptor unwind, declared error mapping, response serialization, and request-scope close. Interceptors SHALL enter in declaration order and unwind in reverse order. An unmapped error SHALL produce a bounded generic 500 response; only compiler-identified declared error types may select a public status and message.

#### Scenario: A handler throws an undeclared internal error
- **WHEN** a route handler throws an error without an explicit public HTTP mapping
- **THEN** the server returns the documented bounded internal-error response and does not expose the error message

#### Scenario: A client disconnects during request work
- **WHEN** a peer disconnects while a generated handler is suspended
- **THEN** only that request scope is cancelled and its owned resources are cleaned up

### Requirement: API documentation is generated from typed contracts
The framework SHALL generate a deterministic API schema from route descriptors, parameter bindings, request and response codecs, and explicit descriptive metadata. Documentation generation SHALL not use runtime reflection and SHALL report missing or incompatible schema information rather than invent it.

`zirk openapi [project-or-source] [--output FILE]` SHALL emit canonical OpenAPI 3.1 JSON from the checked route graph. Without `--output`, the document SHALL be written to stdout. Unsupported type diagnostics SHALL point to the route declaration and name the unsupported type; ordinary `build`, `check`, and `run` SHALL remain independent of API document generation.

#### Scenario: A route has complete codec metadata
- **WHEN** all request and response types have supported schema information
- **THEN** the framework emits a stable API document containing the route and typed contracts

#### Scenario: A route uses an unsupported schema type
- **WHEN** a route type cannot be represented by the documented schema subset
- **THEN** schema generation reports the unsupported type and source route without blocking ordinary execution unless schema output was explicitly required
