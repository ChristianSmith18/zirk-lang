## 1. Promoted fields

- [x] 1.1 Remove W0465 and correct the language specification and the handbook; verify a promoted field used in a method, read and written, compiles without warnings.

## 2. Parameters

- [x] 2.1 Expose the parameters of constructors and methods, and their decorators, to class decorators; verify names, types, and decorator arguments in tests.
- [x] 2.2 Document it in `docs/DECORATOR_SEMANTICS.md` with an example the tests compile.

## 3. Families

- [x] 3.1 Parse and format `implements` on `fn dec`, in any order with the other clauses; verify the round trip.
- [x] 3.2 Reject an unknown name, a name not visible in the file, something that is not a contract, a repeated family, and a contract with members or type parameters; verify each diagnostic.
- [x] 3.3 Report families, inherited ones included, in the decorator metadata; verify from the same file, another file, a source package, and a `.zpkg`.
- [x] 3.4 Document it.
- [x] 3.5 Import a decorator from a module a package publishes with `share mod`; verify from a source package and a `.zpkg`.
- [x] 3.6 Accept `QUERY` as the method of a route, and describe it in the API document; verify the generated table and the document.
- [x] 3.7 Serve routes that return a class, a list of a class, `String`, or `Void`; verify the generated table and a real request.
- [x] 3.8 Answer with `to_response()` for errors that implement `HTTPResponder`, subclasses first; verify with a real request.
- [x] 3.9 Add `HTTPResponse.add_header`; verify repeated, invalid, and forbidden headers, and the limits.
- [x] 3.10 Match the dependencies of a class provider with the parameters of its constructor; verify the plan, each error, and a real request.

## 4. `Class<T>`

- [x] 4.1 Add the type and its checks: a class that satisfies `T`, one that does not, a contract, an unknown name, a generic class, and a variable that shadows a class; verify each in tests.
- [x] 4.2 Accept it as a decorator argument, alone and in a list, and report it to other decorators; verify from another file, a source package, and a `.zpkg`.
- [x] 4.3 Lower it as a value; verify passing, storing, and comparing in compiled programs, and in the interpreter if it supports classes.
- [x] 4.4 Document what it can and cannot do.

## 5. Environment files

- [x] 5.1 Add `std.environment::file`; verify the default and the named file, precedence, permissions, the format, and that errors show no values.
- [x] 5.2 Document it.

## 6. Close

- [x] 6.1 Run the full suite and `openspec validate --strict`.

## 7. Rules on promoted parameters

- [ ] 7.1 Run the `attribute` target of a decorator on a `construct` parameter that declares a field; verify construction, JSON, a later assignment, and the errors.

## 8. Rejections

- [x] 8.1 Add `HTTPRouter.on_rejection`; verify the body, each kind of parameter, the limits, and that nothing changes without it.
- [x] 8.2 Order the failures of a document by the fields of its class.

## 9. Tests without a server

- [x] 9.1 Add `HTTPRequest.create` with the checks of the server; verify valid requests and each refusal.
- [x] 9.2 Add `HTTPModule.service`; verify a provider, one that its module does not export, one that each request creates, and each error.
