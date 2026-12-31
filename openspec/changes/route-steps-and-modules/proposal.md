## Why

Zirkles, the HTTP framework for Zirk, cannot offer guards for one route, interceptors, or modules: the generated routes run nothing but the handler, and the table of routes exists only in the entry file. Writing it also uncovered three errors of the compiler.

## What Changes

- A route can have steps: injected objects that run before its parameters are read, or around the call to its handler.
- A class can group routes, and any package can ask for the routes of that group.
- A provider whose constructor or function throws compiles, and its failure has an answer.
- A function can provide a contract.
- A transient provider can be injected in a class of any scope.
- A generated `JSONCodec` accepts a class with rules such as `require_min_length`, and applies them to every decoded value.
- A `match` in which every case returns or throws ends its function.
- A module lists the providers it owns and exports, and the compiler refuses the ones out of reach.
- `Class<Object>` accepts any class. It and a `Class<T>` whose `T` is a type parameter can be compared with any class.

Nothing here breaks a program that compiles today.

Public impact: this changes normative semantics and public documentation. `../zirk-lang-site` is an impacted companion repository, synchronized after the change is merged.

## Capabilities

### Modified Capabilities
- `zirk-decorators`: steps, groups of routes, providers that throw, and rules in generated codecs.
- `zirk-http`: `HTTPRouteStep` and `HTTPModuleRoutes`.
- `zirk-type-system`: `match` that ends its function, and comparison of class values.

## Impact

- Crates: `zirk-sema`, `zirk-decorators`, `zirk-cli`. Library: `std.http`.
- The framework itself lives outside this change.
