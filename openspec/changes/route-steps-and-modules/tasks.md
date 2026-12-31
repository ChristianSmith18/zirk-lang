## 1. Routes

- [x] 1.1 Run `route_step` records in their stage and order, with their errors; verify the generated table and real requests.
- [x] 1.2 Reject a step without a provider, of another type, with an unknown stage, or for an unknown method.
- [x] 1.3 Return the routes of a `route_group` from any package; verify nested and circular imports, and a class that is not a group.
- [x] 1.4 Check the providers each group owns, imports and exports; verify every message.
- [x] 1.5 Document steps, groups and their providers.

## 2. Errors found by the framework

- [x] 2.1 Compile providers that throw, in each scope; verify the answer of a request and the error at the start.
- [x] 2.2 Apply attribute rules in generated codecs, also to fields with a default; verify each form of the class.
- [x] 2.3 Accept a `match` in which every case returns or throws as the end of a function.
- [x] 2.4 Accept `Class<Object>`, and compare a `Class<T>` of any `T` with a class.
- [x] 2.5 Give each class its own transient provider; verify two consumers of different scopes.
- [x] 2.6 Import the contract that a function provides.
- [x] 2.7 Answer for a contract with the listed class that implements it; verify two modules with different classes, and two classes in one.
- [x] 2.8 Create the request providers that each route uses; verify a failing one and a refused request.

## 3. Close

- [x] 3.1 Run the full suite and `openspec validate --strict`: all green on macOS arm64 at 7cca9070 on 2026-12-31, 5300 tests.
