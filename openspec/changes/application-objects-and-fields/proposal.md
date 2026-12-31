## Why

Zirkles, the HTTP framework, needs two things that a package cannot do today:

- `app.guards(LoginGuard)` and `app.middleware(RequestTimer)` name a class, but
  the package can only receive an object that the application created by hand,
  without its injected services.
- `@Config` with `@Env` on each field needs a decorator that gives a field its
  value when the program starts.

It also found four errors in what already exists.

## What Changes

- `HTTPModule.create(AppModule)` of `std.http` creates the objects of an
  application once, and gives its routes and the steps that its main module can
  receive.
- `builder.initialize_field` lets a class decorator say which function gives a
  field its value.
- `require_at_least` and `require_at_most` also apply to fields.
- A decorator can read a variadic parameter.
- A class called `Timer` no longer stops the libraries that wait with the
  built-in `Timer`.
- `implements Resource<Failure>` can come before the declaration of `Failure`.

## Impact

- `zirk-decorators`, `zirk-sema`, `zirk-ir`, `zirk-cli`, `stdlib/std/http`.
- `HTTPModuleRoutes.of` keeps working.
