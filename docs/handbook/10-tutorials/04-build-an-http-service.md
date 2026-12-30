# Build an HTTP Service

Build a bounded loopback HTTP/1.1 service with one typed route and a JSON
response. The current server API serves a configured finite number of requests
and then releases its listener.

```text
requires {
    network.listen;
}
```

```zirk
import { HTTPError, HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer } from std.http;
import { stderr } from std.io;
import { println } from std.io::stdout;

fn health(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse {
    try {
        return HTTPResponse.from_json(200, { value: 42 });
    } catch JsonConversionError(_) {
        return HTTPResponse.from_text(500, "the response could not be encoded");
    }
}

match HTTPServer.bind("tcp://127.0.0.1:8080") {
    Ok(listener) => {
        mut router: HTTPRouter = HTTPRouter();
        match router.route(HTTPMethod.Get, "/health", health) {
            Ok(_) => match router.serve_and_close(listener, 1) {
                Ok(count) => println(count);
                Error(error) => stderr.println(error);
            };
            Error(error) => stderr.println(error);
        };
    }
    Error(error) => stderr.println(error);
}
```

`HTTPServer.bind` checks the exact listen endpoint before opening the socket. The `requires` entry declares the capability; first use asks for consent to `127.0.0.1:8080`.
`HTTPRouter.route` validates route patterns and rejects duplicate or ambiguous
routes. The server preview uses a finite request bound; this example accepts
one request, sends its response, and closes the listener. For a longer-lived
service, choose an explicit request bound and supervise the serving task.

Route handlers return `HTTPResponse` and declare no errors.
`HTTPResponse.from_json` serializes an object and sets the JSON content type; it
throws `JsonConversionError` for a value with no JSON form, so the handler
catches it. `HTTPResponse.from_json_text` takes JSON that is already serialized.
Use `HTTPResponse.from_stream` when a response should be produced incrementally.
The producer runs on its owning Zirk task, and the transport applies bounded
backpressure while sending chunks.

Exercise the service by starting it and sending one request to
`http://127.0.0.1:8080/health`; the response status is 200, its body is
`{"value":42}`, and the program then prints `1`, the number of requests served. The server and route APIs are a bounded preview; consult
[`std.http`](../04-standard-library/12-std-http.md) for current protocol and
lifecycle limitations.

## Completion contract

- **Prerequisites:** a Zirk compiler with the bundled `std.net` and `std.http`
  preview APIs.
- **Expected success:** one `GET /health` returns JSON with status 200, after
  which the finite server scope exits and releases its listener.
- **Failure recovery:** bind, route, and serving errors are returned as typed
  results; correct the address, permission, or route before retrying.
- **Next:** package reusable behavior as a
  [library](05-build-and-publish-a-library.md).

---

**Previous:** [← Build a Concurrent Worker Pool](03-build-a-concurrent-worker-pool.md) · **Next:** [Build and Publish a Library](05-build-and-publish-a-library.md)
