## ADDED Requirements

### Requirement: Steps and routes for frameworks

`std.http` SHALL provide the contract `HTTPRouteStep`, with `run(request: HTTPRequest, next: HTTPNext): HTTPResponse throws Throwable`, and `HTTPModuleRoutes.of(module)`, which returns the generated routes of a group from any package. For a class that is not a group, it SHALL throw `InvalidArgumentError`.

#### Scenario: Package that serves a module

- **WHEN** a package calls `HTTPModuleRoutes.of(module)` with the `Class<T>` it receives from the application
- **THEN** it obtains the routes of that module
