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

- [x] 7.1 Run the `attribute` target of a decorator on a `construct` parameter that declares a field; verify construction, JSON, a later assignment, and the errors.

## 8. Rejections

- [x] 8.1 Add `HTTPRouter.on_rejection`; verify the body, each kind of parameter, the limits, and that nothing changes without it.
- [x] 8.2 Order the failures of a document by the fields of its class.

## 9. Tests without a server

- [x] 9.1 Add `HTTPRequest.create` with the checks of the server; verify valid requests and each refusal.
- [x] 9.2 Add `HTTPModule.service`; verify a provider, one that its module does not export, one that each request creates, and each error.

## 10. Answers and parameters of a route

- [x] 10.1 Add `status` and `headers` to `RouteDescriptor`; verify them in the answer and in OpenAPI, and each refusal.
- [x] 10.2 Add the bindings `request`, `client_address`, `created` and `form_body`; verify the address with a server and every kind of field of a form.
- [x] 10.3 Add `target.owner_decorators` to a method.
- [x] 10.4 Add `replacements` to `HTTPModule.create`; verify a class that extends the one it replaces, and an object that replaces nothing.
- [x] 10.5 Run the rules of the parameters before the `"around"` steps.
- [x] 10.6 Run the full suite and `openspec validate --strict`.
- [x] 10.7 Add `HTTPResponseEditor`, `HTTPResponse.set_status` and `HTTPResponse.set_header`; verify a handler that returns an object, `Void` and an `HTTPResponse`, and a status without content.
- [x] 10.8 Run the full suite again.
- [x] 10.9 Read the case of an enum as an argument of another decorator, and the alias of the type of a route parameter.

## 11. Names, and what a step knows about its route

- [x] 11.1 Let a package declare in one file a name that another of its files imports from a library.
- [x] 11.2 Give `.value` of a case mapped to text the type of the text.
- [x] 11.3 Add `route_metadata`, `HTTPRequest.route` and `HTTPRouter.add_route_step`; verify a guard and a step around every handler, also with a request that a step replaces, and a program without modules.
- [x] 11.4 Add `route_document` and `HTTPModule.document`; verify that only the routes of the module are in it.
- [x] 11.5 Let a constructor read several fields before one error; verify one, several, and an error of another kind.
- [x] 11.6 Add the binding `body`; verify text, bytes and a refused type.
- [x] 11.7 Make the OpenAPI document follow what `std.data` says about each field; verify renamed, hidden and answer-only fields, and a strict class.
- [x] 11.8 Write the objects of a list in one writer instead of one text for each; measure a route that answers a list.
- [x] 11.9 Run the full suite and `openspec validate --strict`.

## 12. What the first version of Zirkles found

- [x] 12.1 Give every target its own decorators in `target.decorators`, without reading the ones of its members.
- [x] 12.2 Move a triple-quoted text with its opening delimiter when formatting.
- [x] 12.3 Run the full suite and `openspec validate --strict`.

## 13. What using the framework found

- [x] 13.1 Let a class named like something the language provides hide it only in the files that can name the class; verify `App`, `Concurrent` and `Parallel`.
- [x] 13.2 Forward SIGTERM and SIGHUP from `zirk run` to the program, and end with its status.
- [x] 13.3 Protect from threads only what a function value receives; verify a route with `.parallel` beside a service that keeps state.
- [x] 13.4 Run the full suite and `openspec validate --strict`.
- [x] 13.5 End in order when the terminal is closed (SIGHUP), as with SIGTERM.
- [x] 13.6 Answer a body over the limit of the server with `HTTPRouter.on_rejection`; verify HTTP/1.1, a compressed body, HTTP/3, a middleware that passes on another request, and that nothing changes without the function.
- [x] 13.7 Accept PEM files as the identity of a server, and name a key of another certificate; verify a chain in one file, swapped files and a protected key.
- [x] 13.8 Let the limit of the server be the only one of a received body; verify 2 MB as bytes, text, JSON, form and multipart.
- [x] 13.9 Refuse a body by its announced length without waiting for it, and name a port that is taken.
- [x] 13.10 Read the dates of a certificate with `TLSCertificate`.
- [x] 13.11 Run the full suite and `openspec validate --strict`.
- [x] 13.12 Read a multipart body where it is, without copies of the whole nor temporary files; measure 15 MB before and after, and verify more than 64 files and text before the first boundary.
- [x] 13.13 Answer an unknown `Content-Encoding` with 415, through `on_rejection` when there is one.
- [x] 13.14 Give back to the system the large memory that macOS keeps after it is freed; measure a server after 120 bodies of 15 MB.
- [x] 13.15 Run the full suite and `openspec validate --strict`.

## 14. Every form of body

- [x] 14.1 Let a body be optional, as null or its default value; verify JSON, forms, text and bytes, without a body and with one that is not valid.
- [x] 14.2 Read and answer lists: of a class, of text, numbers and `Boolean`; verify the issues of each item and where a long list stops.
- [x] 14.3 Name the field and the reason when one is missing or has another type; verify nested objects, lists, ranges, enums and forms.
- [x] 14.4 Answer a case of an enum with its name, and describe it in the OpenAPI document.
- [x] 14.5 Add `form_file`, and read the texts of a form with files in `form_body`; verify one, several, none, an empty input, and that the body is read once.
- [x] 14.6 Run the full suite and `openspec validate --strict`.
- [x] 14.7 Tell every rule that a parameter does not follow in one error, and name the field of a file in each path.

## 15. HTTP/2 connections that are kept

- [x] 15.1 Answer simultaneous requests over one kept HTTP/2 connection, with TLS and by prior knowledge; verify more requests than handlers, a cancelled one, bodies past the share of the connection, a shutdown and full connections.
- [x] 15.2 Run the full suite and `openspec validate --strict`.

## 16. Many requests at the same time

- [x] 16.1 Judge a route by the fields and collections it shares and by the functions that a function value can be; verify routes that only look safe, in `http_routes`.
- [x] 16.2 Bound the memory of all the bodies of a server with `max_body_memory_bytes`; verify HTTP/1.1 and HTTP/2 with more large bodies than fit.
- [x] 16.3 Accept 1,024 connections and handlers without configuration.
- [x] 16.4 Run the full suite and `openspec validate --strict`.

## 17. Bodies larger than the memory

- [x] 17.1 Receive a form by parts in a route, with its own limit; verify 2 GB, a body without length, a slow client, a silent one, one that leaves, a refusal before reading, many at once, and HTTP/2.
- [ ] 17.2 The same over HTTP/3.
- [x] 17.3 Keep the files of a form on disk, temporary or in a folder that the program chooses; verify a failure, a client that leaves, and a folder without permission.
- [x] 17.4 Send a large body by parts from the client.
- [ ] 17.5 Run the full suite and `openspec validate --strict`.

## 18. Whole requests on several threads

- [x] 18.1 Judge what runs around the routes, and show it in `zirk info --routes`; verify in `http_routes`.
- [x] 18.2 Answer on the thread that received the request, and send what needs the program to it; verify that the answers and a shared counter stay exact under load.
- [x] 18.3 Measure against the previous server and choose the number of threads.
- [x] 18.4 Run the full suite and `openspec validate --strict`.
- [ ] 18.5 Add and remove threads with the load and the processors of the machine; today there are three at most.

## 19. Thousands of connections

- [x] 19.1 Keep 8,000 connections open, with 24,576 tasks and timers; verify that 4,000 waiting requests get their answers.
- [ ] 19.2 Measure the memory of an open connection.
