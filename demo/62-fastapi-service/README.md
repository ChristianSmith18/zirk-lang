# FastAPI-like service

This vertical example uses target-local decorators to declare a route,
typed path and JSON body bindings, validators, application/request scoped
providers, declared error mapping, and an OpenAPI document. The generated
route table is static and calls typed functions directly.

Run the service in one terminal:

```sh
zirk run .
```

The first bind asks for consent to the exact loopback endpoint; the manifest
requests the `network.listen` capability but does not store or grant consent.

The listener serves exactly three requests on `127.0.0.1:18762`. In a second
terminal, send a valid request, a validation failure, and a declared service
failure:

```sh
curl -s -X POST http://127.0.0.1:18762/items/2 -H 'Content-Type: application/json' -d '3'
curl -i -X POST http://127.0.0.1:18762/items/0 -H 'Content-Type: application/json' -d '3'
curl -i -X POST http://127.0.0.1:18762/items/9 -H 'Content-Type: application/json' -d '3'
```

The successful response body is `2:3:1:1`; invalid IDs receive `400`, and
`ServiceFailure` maps to `503 service temporarily unavailable` without
exposing its internal message. The application provider is shared, while a
new request provider is created and closed for each request.

Generate the API contract with:

```sh
zirk openapi .
```

The emitted OpenAPI 3.1 schema includes the integer path parameter and JSON
body, the text response, its `minimum: 1` validator, and the declared `503`
response. The bounded three-request loopback behavior is covered by
`fastapi_like_demo_serves_its_typed_route_over_loopback` in
`crates/zirk-cli/tests/end_to_end.rs`. The test copies the demo sources into a
fresh temporary project, starts the compiled service, sends all three requests,
and checks their status and response bodies.
