# NestJS-like modular service

This vertical example uses separate provider, controller, and route modules.
The route table is generated from typed metadata and constructs a request
scoped `CatalogController` from application and request scoped providers.
The HTTP router's ordered middleware supplies an authorization guard. A
typed direct-call interceptor wraps the controller invocation inside the
generated route handler, so interceptor unwind occurs before request cleanup.
Neither path uses runtime decorator discovery.

Run the service:

```sh
zirk run .
```

The first bind asks for consent to the exact loopback endpoint. The service
handles two requests on `127.0.0.1:18763`. In another terminal, send one
request without credentials and one authorized request:

```sh
curl -i -X POST http://127.0.0.1:18763/catalog
curl -i -X POST http://127.0.0.1:18763/catalog -H 'Authorization: Bearer demo'
```

The first request returns `401 unauthorized`. The second returns
`200 catalog:1:1`. The middleware guard rejects the first request before
dispatch. For the authorized request, the interceptor logs before and after
the controller call, then the request provider closes. The application
provider closes when serving ends.

The loopback demo is exercised by
`nestjs_like_modules_run_guard_interceptor_and_scoped_lifecycle` in
`crates/zirk-cli/tests/end_to_end.rs`. The existing provider graph tests cover
missing, ambiguous, cyclic, and scope-invalid dependencies; the HTTP/2
disconnect test verifies cancellation cleans only the disconnected request
while a sibling request continues.
