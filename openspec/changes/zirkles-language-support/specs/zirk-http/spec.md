## ADDED Requirements

### Requirement: A response accepts one more header

`HTTPResponse.add_header(name, value)` SHALL add a validated header to an existing response and keep the ones it has. It SHALL reject invalid and transport-owned names, invalid values, `Set-Cookie`, and headers over the limits, leaving the response unchanged.

#### Scenario: CORS middleware

- **WHEN** a middleware calls `add_header("Access-Control-Allow-Origin", origin)` on the response of `next`
- **THEN** the client receives that header together with the original ones

### Requirement: A class provider receives its dependencies through its constructor

A `provider` record emitted for a class SHALL match its dependencies, in order, with the parameters of a constructor of that class; with several constructors, with the first one that takes them. A dependency of another type, and a required parameter without a dependency, SHALL be compile-time errors.

#### Scenario: Controller with a service

- **WHEN** a class declares `construct(private items: ItemsService)` and its decorator emits a provider with the dependency `ItemsService`
- **THEN** each object the program creates for it receives the `ItemsService` of its scope
