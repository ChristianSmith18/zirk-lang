## Why

Zirkles, the HTTP framework for Zirk, injects services through constructors and recognizes its own decorators. Four gaps in the language stand in the way:

- The short form of injection, `construct(private store: Store)`, warns with W0465 as soon as a method uses `store`.
- A class decorator does not see the constructor's parameters or their decorators, so it cannot work out what to inject.
- A decorator cannot say what it is for, so a framework can recognize decorators only through a list of names.
- A class cannot be a decorator argument, as in `@Guards(LoginGuard)`.

## What Changes

- Remove the W0465 warning. A field declared in the constructor is an ordinary field.
- Each entry of `target.members` gains `parameters`, and each parameter gains `decorators`.
- `fn dec` accepts `implements` with one or more contracts, called its families. A reader sees them in `families`, also when the decorator comes from a package.
- Two limits found while writing the framework: a decorator can be imported from a module of a package (`from zirkles::routing`), and a route can declare the `QUERY` method.
- Generated routes write a returned class as JSON, and answer with the response an error chooses. `HTTPResponse` accepts one more header.
- `std.environment` reads an environment file: `.env` by default, or another one for each environment.
- New type `Class<T>`: a class that is `T` or satisfies it. A class name can be a decorator argument or an ordinary value of that type.

The owner approved the first three with the framework design on 30 December 2026, and `Class<T>` on 31 December 2026.

Nothing here breaks a program that compiles today.

Public impact: this changes normative semantics, public documentation, and syntax examples. `../zirk-lang-site` is an impacted companion repository, synchronized after the change is merged.

## Capabilities

### Modified Capabilities
- `zirk-classes`: no legibility warning for promoted fields.
- `zirk-decorators`: parameter metadata and decorator families.
- `zirk-http`: headers of an existing response.
- `zirk-environment`: environment files.
- `zirk-type-system`: the type `Class<T>`.
- `zirk-grammar`: the `implements` clause of a decorator.

## Impact

- Crates: `zirk-ast`, `zirk-parser`, `zirk-sema`, `zirk-decorators`, `zirk-format`, and `zirk-cli` (packages, project imports). `Class<T>` also touches `zirk-ir` and code generation.
- The framework itself lives outside this change.
