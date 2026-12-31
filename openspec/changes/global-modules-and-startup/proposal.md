## Why

Zirkles needs services that every module can receive, such as a logger, without
listing their module in each `imports`. It also needs to show what an
application creates when it starts, as NestJS does.

Its work found errors in what already exists, in the members of abstract
classes, the local time, caught errors and `Atomic` static fields.

## What Changes

- A module can be `global`: every module receives what it exports.
- `HTTPModule.create` and `HTTPModuleRoutes.of` take a function that receives
  each module and object while the application starts.
- When an object cannot be created, `HTTPModuleError` names it and its module.
- A value seen as an abstract class always uses its own members.
- An error that is caught by its class is accepted as any type it implements.
- `Time.now_local()` and `DateTime.now_local()` keep the fraction of a second.
- A program can call its classes `Timer`, `File`, `Directory` or `Class` beside
  any library. `Iterator` and `Iterable` are refused where they are declared.
- A provider without `share` is reported at its class.
- Changing an `Atomic` in a static field is an error, as for a list.

## Impact

- `zirk-sema`, `zirk-ir`, `zirk-codegen-llvm`, `zirk-interpreter`,
  `zirk-runtime`, `zirk-cli`, `stdlib/std/http`.
- What a constructor throws while the application starts now reaches the caller
  as the cause of an `HTTPModuleError`.
- `global` is optional, so existing descriptors keep working.
