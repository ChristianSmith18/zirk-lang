# `std.http`

`std.http` provides an HTTP client and server built on [`std.net`](11-std-net.md).
It includes immutable URLs, validated headers, typed methods and status codes,
streaming bodies, connection pooling, cookies, redirects, middleware, and
Server-Sent Events (SSE), and bounded WebSocket clients and servers.
HTTP operations share one application API across HTTP/1.1 and HTTP/2, with an
optional native HTTP/3 client and bounded HTTP/3 server/WebSocket endpoints.

All waiting operations suspend cooperative branches, body flow applies backpressure, disconnects
cancel their structured work, and network permissions are revalidated at every
dynamic destination. Framework routing, dependency injection, templating, and ORM
behavior belong in packages built on this module.

> **Implementation status:** this page is the normative public contract, and
> its operations are available. HTTP/3 needs the runtime's optional `http3`
> feature. An unavailable operation is reported explicitly and never weakens
> parsing, TLS, permissions, limits, or cancellation behavior.
>
> The library provides `URL.parse`, one-shot `HTTP.get` and
> `HTTP.head`, JSON `HTTP.query` plus `HTTP.query_with_content_type` for an
> explicit validated query media type, UTF-8 text `HTTP.post`, JSON
> `HTTP.post_json`, `HTTP.post_json_value<T>` for values implementing the
> static `HTTPJsonSerializable<T>` contract, opaque byte `HTTP.post_bytes`, and
> `HTTP.get_stream` for a
> task-owned response body. `HTTP.request_stream` streams a one-pass body for
> any `HTTPMethod`, and `HTTP.request_stream_named` accepts RFC method tokens
> for extension methods; `HTTP.post_stream` is the POST convenience wrapper.
> Their producer has type `Fn(UInt64) => Array<Byte>` and receives a zero-based chunk index,
> returns an empty array at EOF, and each non-empty fragment is copied under a
> 64 KiB per-fragment limit, without a limit for the whole body. On HTTP/1.1 the
> runtime uses chunked transfer coding, or `Content-Length` after
> `headers.declare_body_size(size)`. The producer runs on its owning Zirk task and a
> single-slot queue applies backpressure. `request_stream_result` and
> `request_stream_named_result` accept `Result<Array<Byte>,
> HTTPStreamProducerError>`: `Cancelled` returns `HTTPError.Cancelled`, while
> `Failed` returns `HTTPError.Transport`. A producer error aborts the upload and
> closes any connection already opened. The one-shot stream helpers send once;
> reusable-client retry and redirect APIs replay streams only when explicitly
> enabled and require deterministic output by chunk index. `HTTP.request` sends the standard method enum except
> `HTTPMethod.Connect`; `HTTP.request_named` sends validated extension method
> tokens except the exact `CONNECT` token. These ordinary request APIs return
> `HTTPError.UnsupportedMethod` for CONNECT before permission lookup or
> connection setup. The explicit
> `HTTP.get_cached` and `HTTP.request_cached` methods provide a bounded
> process-local cache partitioned by approved project/manifest, with freshness,
> `Vary`, `Age`, and conditional validator handling for GET/HEAD/QUERY; cache
> state is not yet owned by `HTTPClient`. The reusable client
> supports `HTTPClient.create(max_origins = 8)`,
> `create_with_trust_roots(roots, max_origins = 8)`,
> `create_with_proxy_and_trust_roots(proxy, roots, max_origins = 8)`,
> `request(method, url, body,
> headers)`, `request_named(token, url, body, headers)` for validated extension
> methods, `request_following(method, url, body, headers, policy,
> max_redirects = 5)`, `request_body(method, url, HTTPBody)`,
> `request_body_following(method, url, HTTPBody, policy, max_redirects = 5)`,
> opt-in `enable_cookies()`, and `close()`. Redirect handling is opt-in through
> `HTTPRedirectPolicy.Never` (the default when callers use ordinary request
> methods), `SameOrigin`, or `Follow`. Each hop uses the same client and
> rechecks the destination origin grant. Cross-origin redirects strip known
> credential headers and fields marked with `add_sensitive`/`set_sensitive`
> while preserving ordinary headers.
> It keeps at most one
> HTTP/1.1 or HTTP/2 connection per origin in a bounded LRU pool.
> `HTTPClientOptions.create_with_protocol(protocol, ...)` accepts
> `HTTPProtocolPreference.Auto`, `HTTP1`, `HTTP2`, or `HTTP3`. With the native
> runtime's optional `http3` feature, `Auto` tries HTTP/3 first for direct HTTPS
> requests. If establishing the QUIC connection fails with a transport,
> protocol, or timeout error, that origin is temporarily marked unavailable
> for HTTP/3 and the request uses HTTP/2/HTTP/1.1. Once an HTTP/3 session is
> established, request errors are returned and the request is never replayed.
> The bounded unavailable-origin cache expires after 60 seconds. Proxy clients use
> HTTP/2/HTTP/1.1. Explicit `HTTP3` requires direct HTTPS, TLS 1.3 and `h3`
> ALPN, disables 0-RTT, and rejects configured proxies.
> `HTTPResponse.protocol()` reports `HTTP1`, `HTTP2`, `HTTP3`, or `Unknown`.
> Integration tests verify HTTP/1.1 and HTTP/2 reporting against independent
> peers. A client may be shared by tasks in the same
> approved executor and project/manifest identity. HTTP/1.1 requests to one
> origin use a cooperative FIFO queue, and other origins do not wait for it; HTTP/2 allows up to eight simultaneous streams on
> one connection. Every request checks its exact network consent. `close()` waits
> for admitted operations. If cancellation interrupts `close()` before the
> drain completes, the client remains open and may be closed again. Executor
> shutdown closes any remaining client handles. HTTPS uses
> platform trust roots by default. `create_with_trust_roots` accepts 1–64 DER
> certificates (64 KiB each, 1 MiB aggregate) and replaces platform roots for
> that client; invalid roots fail before networking. A signed-approval
> compiled-Zirk loopback E2E verifies two requests authenticate and reuse one
> TLS connection with a custom root. A signed-approval compiled-Zirk E2E also
> verifies two simultaneous HTTP/2 streams reach the server before either
> response is released, over the same authenticated TLS connection.
> The client also exposes opt-in bounded
> retries for replayable safe methods on transport/timeout failures.
> Configurable `HTTPClientOptions` carries `connect_timeout_ms`,
> `response_headers_timeout_ms`, `response_idle_timeout_ms`, `max_origins`,
> and the protocol preference.
> Each timeout is validated from 1 ms through one hour, and the origin pool is
> bounded from 1 through 32 entries. The options object is accepted by direct,
> custom-trust-root, proxy, and combined proxy/custom-root client factories.
> TLS identity validation always uses the URL host for SNI and certificate-name verification with either platform roots or explicitly supplied DER roots. The public HTTP client API exposes no custom verifier or hostname override. `HTTPClient.create_with_identity` presents a client certificate, only to the origins it lists. The first HTTP/environment delivery passed full-workspace CI on macOS ARM64, Linux x86_64, Linux ARM64, and Windows x86_64 (run 39359107965). The networking extension adds UDP, local IPC, interface snapshots, extended TLS, native HTTP/3, and injected browser Fetch; see the dated evidence in the feature-status catalog for its target-by-target status. Generic response-producer backpressure remains covered by HTTP/1.1 and HTTP/2 Unix fixtures and HTTP/2 on Windows; the Windows HTTP/1.1 slow-consumer fixture remains Unix-gated.
> `HTTPServer.bind`
> applies the exact listener grant, and `HTTPFormData.parse(request)` parses
> bounded `application/x-www-form-urlencoded` bodies with repeated-value access.
> `HTTPResponse.header_values(name)` preserves repeated values for buffered and streamed responses, and
> `read_chunk(max_bytes)` returns byte chunks, EOF, or a
> typed error and caps each chunk at 64 KiB; call `close()` to abort an unread
> body. Task completion also closes abandoned streams. `HTTPResponse` exposes
> `status_code()`, one-shot `bytes(): Result<Array<Byte>, HTTPError>`, strict
> UTF-8 `text()` decoding, and `header_values(name)` for case-insensitive
> lookup that preserves repeated
> values. `HTTPRequest` exposes parsed `method()`, `target()`, `body()`, and
> `header_values(name)`; request-header lookup preserves repeated values in
> wire order. `HTTPServer.bind(endpoint)` returns a listener after the exact
> listen-consent check and maps TCP failures to `HTTPError`. The library's
> `HTTPServer.serve_once(stream, handler)`
> handles one accepted TCP stream; `HTTPServer.serve_next(listener, handler)`
> accepts and serves one connection, while
> `HTTPServer.serve_many(listener, max_requests, handler)` serves up to a fixed
> number of connections concurrently and returns how many it served once they
> have all finished; a connection that fails counts as one of them and does not
> stop the others. `HTTPServer.serve_many_and_close` provides the same finite
> scope and then closes its listener. `HTTPServer.bind_tls(endpoint, chain, key)` creates an explicitly
> identified TLS listener with HTTP ALPN, and `serve_tls_once(stream, handler)`
> serves one request on an accepted stream. It uses HTTP/2 when ALPN selects
> `h2` and otherwise falls back to HTTP/1.1; TLS/network permissions remain
> enforced by `TLSListener`. `HTTPServer.serve_forever(listener, handler)`,
> `HTTPRouter.serve_forever(listener)` and `serve_tls_forever(listener)` accept
> connections until the program is asked to end or their owner task is
> cancelled; see [Ending a server](#ending-a-server). Each connection runs on its
> own task, TLS handshake included, so an idle or failing peer delays nobody
> else. These methods, and those that take an `HTTPServerControl`, keep an
> HTTP/1.1 connection open for further requests; see
> [Kept connections](#kept-connections). The finite methods answer one request
> per connection. Without `HTTPServerOptions`, at most 8000
> connections are open, up to 8000 handlers are in progress at once, a peer has 10 seconds to send
> its request headers, and a shutdown drains for 30 seconds. The `forever`
> methods take `options:` to change this, except `max_requests`, which does not
> apply to them. `max_connections` and `max_handler_tasks` go up to 8000; HTTP/3
> takes up to 256 connections. Handlers may
> interleave wherever they suspend, including when they share captured mutable
> state; set `max_handler_tasks: 1` to run one handler at a time.
> Cancellation releases the listener. `HTTPRouter.route(method, pattern, handler)` registers bounded,
> method-aware routes with named `:parameter` segments; duplicate and
> equal-specificity ambiguous routes are rejected, and matched parameters are
> percent-decoded. `HTTPRouteParameters.get(name)` returns the optional value
> for a named parameter; `name(index)` and `value(index)` provide ordered
> access. `HTTPRouter.serve(listener, max_requests)` uses the same finite
> connection bound and concurrency. A router
> returns 404 when no route path matches and 405 when the path matches only
> other methods. Both server entry points require the program's explicit listen
> permission. Handler cancellation is cooperative at task safe points; CPU-only
> code is not preempted.
> For controlled shutdown, create `HTTPServerControl` and a validated
> `HTTPServerOptions` value, then use `HTTPServer.serve_until_shutdown` or
> `serve_tls_until_shutdown`. They hold at most `max_connections` connections
> open at once and run at most `max_handler_tasks` handlers at once, wherever
> they run.
> `max_requests` bounds the requests of the whole call (65536 by default; pass
> `UInt64.MAX` to serve until shutdown). Each peer has `header_timeout_ms`
> (default 10000) to send its request headers. Independently of these options,
> a server gives a peer 60 seconds in total to send a request body and 60
> seconds to take a response; each chunk of a streaming response must be taken
> within 60 seconds. HTTP/3, and a connection that carries several requests,
> apply the 60 seconds to each piece of a response instead. The second kind also
> closes when its peer falls 60 seconds behind a rate of 16 KiB per second; see
> [Server limits](#server-limits). `HTTPRouter` provides matching TCP, TLS, and
> `serve_http3` wrappers. The control is shareable across structured tasks;
> repeated `request_shutdown()` calls are idempotent. It wakes a pending TCP/TLS
> accept and stops HTTP/3 admission, which drains active handler tasks up to
> `drain_timeout_ms` before cooperative cancellation. The listener remains
> owned by the task that creates and serves it, so bind inside that task rather
> than trying to transfer a listener between tasks. The task stack remains
> fixed at 128 KiB.
> Canceling the owning `Job` while `serve_many` is waiting in `accept()` stops
> admission and releases the listener when the task exits. A compiled-Zirk
> HTTP/1.1 E2Es cancel a job while a route handler is suspended in
> `Timer.sleep`; they verify no late response and listener release on macOS
> aarch64 and Linux ARM64. A separate signed compiled-Zirk E2E on macOS and
> Linux ARM64 now cancels middleware at the same safe point and verifies no
> late response and listener release. A bounded
> handler deadline now requests cooperative cancellation after 30 seconds.
> It takes effect when the handler reaches a task cancellation safe point,
> such as a timer or I/O wait; CPU-only handlers are not preempted and may
> exceed that interval. Disconnect-triggered cancellation propagates an
> HTTP/1.1 peer disconnect to a cooperatively suspended handler in a native
> runtime loopback test. The finite HTTP/2 server scope gives graceful shutdown
> five seconds to drain; after that it closes remaining streams and returns
> `HTTPError.Timeout`. Each admitted HTTP/2 stream runs its route callback in
> an independently cancelable Zirk task on the owning executor, with at most
> eight active handler tasks. A compiled-Zirk E2E sends two requests over one
> TLS/HTTP/2 connection and verifies both sleeping handlers overlap on macOS
> aarch64 and Linux ARM64. Stream
> disconnect cancellation is covered by a separate runtime loopback test.
> A 405 response includes a deduplicated, stable-order `Allow` field for the
> methods registered on the matching route paths.
> `HTTPResponse.method_not_allowed(patterns, methods, path)` builds the same
> response for a manual dispatcher.
> `HTTPResponse.try_from_bytes(status, body)` checks the HTTP status range
> (100–599) and 16 MiB body bound before constructing a response.
> `HTTPResponse.try_from_text` and `.try_from_json` apply the same checks while
> adding the matching text or JSON content type. JSON syntax and serialization
> remain the caller's responsibility.
> Server handlers can construct UTF-8 responses with
> `HTTPResponse.from_text(status, text)`, JSON responses from ordinary Zirk
> objects with `HTTPResponse.from_json(status, object)`, and responses from
> pre-serialized JSON text with `HTTPResponse.from_json_text(status, json)`.
> Object serialization uses `JSON.stringify` and throws a catchable
> `JsonConversionError` for cycles or values without a JSON representation.
> The text constructor preserves the supplied bytes as text and does not
> validate JSON syntax.
> Typed response decoding is available as `response.json<T>()`, or the equivalent
> `decode_json<T>(response)`, for types that implement `HTTPJsonParsable<T>` with
> a static `parse_json(String)`; both use compile-time specialization. A parser
> failure maps to `HTTPError.InvalidJson`, while invalid response UTF-8 remains
> `HTTPError.InvalidText`.
> `HTTPHeaders.create()` provides a validated in-memory collection with
> case-insensitive `get`/`get_all`, ordered repeated values, and bounded
> `add`/`set`. Use `add_sensitive` or `set_sensitive` for custom credential
> fields; they are redacted in runtime diagnostics and removed on cross-origin
> redirects. `HTTP.request(method, url, body, headers)` sends an explicit
> method, bounded byte body, and validated request headers; its compiled-Zirk
> E2E verifies PATCH, a custom header, and the exact body on the wire.
> `HTTPResponse.try_with_headers(status, body, headers)` attaches
> the validated collection to a bounded server response and returns typed
> status/body errors. The native server validates the encoded header block
> again before sending it. Protocol-owned framing and Host headers cannot be
> supplied through `HTTPHeaders`.
> `HTTPEventStream.connect(url)` and `next_event()` provide a demand-driven
> SSE client. Each event exposes its type, multiline data, persistent
> `Last-Event-ID`, and optional retry delay. The native stream validates the
> response media type, bounds parser state, and closes the response on EOF,
> explicit close, task cancellation, or parsing/transport failure.
> `HTTPServerEvent.encode(data, event_type?, id?, retry_ms?)` builds one
> bounded UTF-8 event frame for an `HTTPResponse.from_stream` producer. It
> preserves multiline data and optional reconnection metadata, treats an
> empty event name as the default `message` event, and emits an empty `id:`
> field to reset the reconnect cursor. Event names and IDs reject line
> injection; data fields, event lines, and encoded frames are bounded. A
> compiled-Zirk E2E verifies framing, retry values, empty-ID reset, and
> injection rejection. Use `HTTPResponse.from_sse_stream(producer,
> heartbeat_ms?)` to create an event-stream response with an optional
> bounded heartbeat interval.
> Server responses can stream bounded chunks with
> `HTTPResponse.from_stream(status, headers, producer)`. The callback runs on
> the server task, receives a zero-based `UInt64` chunk index, and returns an
> `Array<Byte>`; an empty array ends the response. HTTP/1.1 and HTTP/2 transport
> paths apply bounded buffering and backpressure. `connect_with_reconnect`
> enables demand-driven SSE reconnection.
> `HTTP.get_stream_with_headers(url, headers)` opens a streaming GET with
> validated caller headers. `HTTPEventStream.reconnect(url, last_event_id)`
> uses this path to open a new stream and sends
> the validated `Last-Event-ID` request header. Alternatively,
> `HTTPEventStream.connect_with_reconnect(url)` maintains a demand-driven
> stream using the latest valid server `retry:` delay (3 seconds initially)
> and the persistent non-empty `Last-Event-ID`. It retries initial and later
> transport/timeout failures; values above 2,147,483,647 milliseconds saturate
> to that limit. Waits use cancellation-safe `Timer.sleep`;
> permission, cancellation,
> protocol, and other errors are returned without retry. A `204 No Content`
> response closes the stream without reconnecting. Call `close()` to stop.
> Buffered response bodies remain subject to the runtime body limit.
> `HTTP.post_json(url, json)` validates the JSON document before networking,
> sends `Content-Type: application/json`, and reports malformed JSON as
> `HTTPError.InvalidJson`.
> `HTTP.post_json_value<T>(url, value)` calls the type's static
> `HTTPJsonSerializable<T>.to_json(value)` method, then uses the same local
> JSON validation and transport path. Implementations own field naming and
> escaping; a serialization error maps to `HTTPError.InvalidJson`.
> `HTTP.get_following(url, max_redirects = 5)` follows at most 20 hops and only
> 301, 302, 303, 307,
> and 308 responses, resolves one `Location` header per hop, rejects malformed
> or ambiguous locations, and rechecks the exact network consent through each
> ordinary `HTTP.get` call. Both it and `HTTPClient.get_following` use iterative
> loops, so the 20-hop maximum does not grow the Zirk task stack. Its
> approved-project E2E covers a relative redirect,
> a cross-origin consent denial, and a redirect loop limit on macOS.
> `HTTPClient.request_following_with_history` and
> `request_body_following_with_history` return `HTTPRedirectResult`, which
> keeps the final `HTTPResponse` and a bounded list of followed hops. Each hop
> records the method, status, and normalized destination; user information is
> removed, every query string is replaced with `?redacted`, fragments are
> discarded, and each stored destination is capped at 8 KiB. A compiled-Zirk E2E verifies
> a `POST` to `303` transition, cross-origin credential stripping, and that the
> original query value is absent from printed and JSON history. `history_json()`
> returns a bounded JSON array with string delimiters escaped.
> The operations in this chapter are available. A limit that applies to one of
> them is stated where it is described.

## Imports and naming

Namespace and direct imports expose the same symbols:

```zirk
import { HTTP, HTTPClient, HTTPHeaders, HTTPMethod, URL } from std.http;
import { stderr } from std.io;
import { println } from std.io::stdout;

fn main(): Void {
    match URL.parse("https://example.com") {
        Ok(url) => {
            match HTTP.get(url) {
                Ok(response) => {
                    println(response.status_code());
                    _ = response.close();
                }
                Error(error) => stderr.println(error);
            }
            inmut empty_body: Array<Byte> = [];
            match HTTPClient.create(8) {
                Ok(client) => {
                    match client.request(HTTPMethod.Get, url, empty_body, HTTPHeaders.create()) {
                        Ok(response) => {
                            println(response.status_code());
                            _ = response.close();
                            println("response closed");
                        }
                        Error(error) => stderr.println(error);
                    }
                    _ = client.close();
                    println("client closed");
                }
                Error(error) => stderr.println(error);
            }
        }
        Error(error) => stderr.println(error);
    }
}
```

HTTP-family acronyms remain uppercase: `HTTP`, `HTTPS`, `URL`, `URI`, `SSE`,
`WebSocket`, `HTTPClient`, `HTTPRequest`, and `HTTPResponse`.

## Methods, including `QUERY`

`HTTPMethod` includes the standard methods `Get`, `Head`, `Post`, `Put`,
`Patch`, `Delete`, `Options`, `Connect`, `Trace`, and `Query`. The generic
`request` API accepts standard methods other than `CONNECT`, plus extension
methods; dedicated methods provide the ordinary spelling. `CONNECT` changes
the connection into a bidirectional tunnel after a successful response, so it
is rejected by ordinary request methods before network I/O. The proxy and
WebSocket APIs manage their own CONNECT tunnels. `HTTPMethod.is_safe` and
`HTTPMethod.is_idempotent` expose each method’s standard safety and idempotency
classification; QUERY is true for both, while POST is false for both.
`HTTP.method_name(method)` returns the exact uppercase wire token, including
`"QUERY"` for `HTTPMethod.Query`. `HTTP.request_named(method, url, body,
headers)` accepts an additional RFC method token such as `"M-SEARCH"`; the
runtime rejects malformed tokens and `CONNECT` before permission lookup or
connection setup. An invalid method token returns
`HTTPError.InvalidArgument`; `CONNECT` returns
`HTTPError.UnsupportedMethod` because ordinary requests do not create tunnels.

```zirk
client.request(HTTPMethod.Get, url, no_body, HTTPHeaders.create())
client.request_body(HTTPMethod.Post, url, HTTPBody.Json(command))
client.request(HTTPMethod.Put, url, replacement_bytes, headers)
HTTP.query(url, filter_json)
HTTP.request(HTTPMethod.Patch, url, body_bytes, headers)
HTTP.request_named("M-SEARCH", url, body_bytes, headers)
```

`QUERY` follows RFC 10008. It asks the target resource to process enclosed
query content without changing resource state. It is safe, idempotent, and
cacheable; unlike `GET`, its content has defined semantics, and unlike `POST`,
it may be retried automatically when the retry contract permits. Every QUERY
request, including one with an empty body, requires one valid, concrete
`Content-Type`; wildcard media ranges such as `application/*` and `*/*` are
rejected because they do not identify the query content format. `HTTP.query`
sends JSON by default;
`HTTP.query_with_content_type(url, body, content_type)` lets the caller choose a
validated query media type without content sniffing. Servers may advertise
accepted formats through `Accept-Query`. Native clients validate received
`Accept-Query` fields as RFC 9651 Structured Field lists and preserve their raw
values through `HTTPResponse.header_values("accept-query")`. The field accepts
the RFC's `type/*` and `*/*` wildcards; a QUERY request's `Content-Type` still
must name a concrete format. A server can
advertise formats by adding a validated `Accept-Query` field to the
`HTTPHeaders` passed to `HTTPResponse.try_with_headers`; the compiled-Zirk
server E2E verifies the field reaches the wire. Typed format matching and
automatic query-format negotiation are left to application policy; RFC 10008
defines capability discovery through `Accept-Query`, not a client selection
algorithm.
When a QUERY response is `303 See Other`, `HTTPResponse.indirect_result_url(base)`
validates its single `Location` value and resolves it against the original URL.
It returns `HTTPIndirectResult.Direct` for a direct result and
`HTTPIndirectResult.Redirect(url)` for an indirect result. To follow redirects explicitly,
`HTTP.query_following(url, body, max_redirects)` and
`HTTP.query_following_with_content_type(url, body, content_type, max_redirects)`
provide a bounded loop. A `303` switches to GET; `301`, `302`, `307`, and `308`
preserve QUERY and replay its buffered content. Each hop rechecks URL validity,
network permission, and TLS identity. The default limit is five redirects and
the maximum is twenty.

```zirk
inmut filter = "\{\"published_after\": \"2026-01-01\"\}";

match HTTP.query(url, filter) {
    Ok(response) => println(response.status_code());
    Error(error) => stderr.println(error);
}
```

Libraries and applications must not treat QUERY as permission to mutate state.
Servers that implement a query endpoint are responsible for preserving its safe
semantics. Automatic retries remain bounded and occur only before a response is
observed or where protocol semantics prove them safe.

## URLs

Printing a `URL` shows it without user information or fragment, and with its
query replaced by `?redacted`; `as_string()` gives the whole value. A request
prints its method and path, and a response its status; neither prints headers,
cookies or bodies.

`URL` is immutable, validated, and normalized without losing significant
escaping. `URL.parse`, `URL.resolve`, and `as_string()` handle whole URLs; the
accessors and builders below handle their components. Parsing rejects malformed syntax and credentials where the
selected policy forbids them; resolution follows URI reference rules.

```zirk
match URL.parse("https://api.example.com/users?page=2") {
    Ok(url) => match URL.resolve(url, "?page=3") {
        Ok(next) => println(next.as_string());
        Error(error) => stderr.println(error);
    }
    Error(error) => stderr.println(error);
}
```

`scheme()`, `host()`, `port()`, `explicit_port()`, `path()`,
`path_segments()`, `query()`, `query_parameters()`, `fragment()`, and `origin()`
read one component. A default port is not stored, so `explicit_port()` is null
for it. `URL.builder()` and the `with_scheme`, `with_host`, `with_port`,
`with_path`, `with_path_segments`, `with_query`, `with_query_parameter`, and
`with_fragment` methods return new values. Each component is percent-encoded
once; significant escapes that are already present are kept. A segment such as
`a/b c` renders as `a%2Fb%20c` and reads back as one segment. Credentials,
control characters, and `.` or `..` segments are rejected.

```zirk
mut built = URL.builder()
.host("api.example.com")
.path_segment("a/b c")
.query_parameter("q", "x&y")
.build();
```

`request.query_parameters()` and `url.query_parameters()` return decoded
parameters with `get`, `get_all`, `contains`, and typed reads such as
`get_int32`. Order and repetition are preserved, malformed encoding is a typed
error, and a query is limited to 64 KiB and 1,024 parameters. A route handler
reads `parameters.get("id")` or `parameters.get_int32("id")`; typed reads return
`Value`, `Absent`, or `Invalid`.

## One-shot requests

`HTTP.get`, `HTTP.query`, and the other namespace methods create one logical
request with secure defaults:

```zirk
import { HTTP, URL } from std.http;
import { stderr } from std.io;
import { println } from std.io::stdout;

fn main(): Void {
    match URL.parse("https://api.example.com/profile") {
        Ok(url) => match HTTP.get(url) {
            Ok(response) => {
                println(response.status_code());
                _ = response.close();
                println("response closed");
            }
            Error(error) => stderr.println(error);
        }
        Error(error) => stderr.println(error);
    }
}
```

One-shot calls do not retain cookies between requests. Implementations may use a
shared safe transport pool internally, but authentication, cookie, proxy, and
other caller-visible state never leaks between unrelated calls.

For a secret credential, use the explicit write-only sink:

```zirk
match Env.get_secret("API_TOKEN") {
    Ok(token) => {
        inmut empty_body: Array<Byte> = [];
        match HTTP.request_with_secret_header(
            HTTPMethod.Get,
            url,
            empty_body,
            HTTPHeaders.create(),
            "Authorization",
            token,
        ) {
            Ok(response) => handle(response);
            Error(error) => report(error);
        }
    }
    Error(error) => report_secret_error(error);
}
```

The sink requires HTTPS and the exact `network.connect capability` grant for the
request URL. It rejects an existing field with the same name, never converts
the secret to a Zirk `String`, and does not follow redirects.

## Reusable clients

A client is created with the number of origins it may keep connections to:

```zirk
match HTTPClient.create(8) {
    Ok(client) => {
        _ = client.enable_cookies();
        match client.request(HTTPMethod.Get, url, [], HTTPHeaders.create()) {
            Ok(response) => println(response.status_code());
            Error(error) => println(error.to_string());
        }
        _ = client.close();
    }
    Error(error) => println(error.to_string());
}
```

`create` accepts 1–32 origins. `request_named` accepts a validated HTTP token,
including registered extension methods. A client handle can be shared between
tasks in the same approved project/manifest. Access uses a FIFO cooperative
queue, so waiting callers do not block the Zirk scheduler. HTTP/1.1 requests
remain sequential; one HTTP/2 connection can carry up to eight concurrent
requests. The queue bounds in-flight requests and every request rechecks its
exact origin grant. Call `close()` to release the pool; it waits for active
requests first. Executor shutdown closes any client left open after all sibling
tasks finish. Cookie storage is disabled by default; when enabled it is
bounded, in-memory, and scoped to the client. The connection pool reuses
HTTP/1.1 and HTTP/2 connections selected through TLS ALPN. HTTPS uses the
platform trust store by default. For a private PKI,
`HTTPClient.create_with_trust_roots(roots, max_origins = 8)` accepts a non-empty
array of DER certificates and replaces the platform roots for that client;
invalid roots fail before networking. Signed-approval compiled-Zirk loopback
E2Es verify authentication and connection reuse using an explicit test root
for HTTP/1.1 and HTTP/2. The HTTP/2 E2E runs two shared-client requests at the
same time and holds both server responses until both streams arrive. HTTP/2
framing, connection state, and response decoding run on the native reactor;
cancelling one request resets only its stream. Explicit proxy constructors are
available. `HTTPClientOptions` sets connect, response-header, and response-body
idle timeouts independently; each accepts 1 to 3,600,000 ms, with defaults of
10,000, 30,000, and 30,000 ms. Reading a whole buffered response may also wait
for at most ten idle timeouts in all, plus one second for every 16 KiB
received, so a server that trickles bytes cannot hold a request indefinitely;
streamed responses have only the idle timeout. The options compose with direct, proxy, custom
trust-root, and proxy-plus-trust-root clients through
`create_with_options`, `create_with_options_and_proxy`,
`create_with_options_and_trust_roots`, and
`create_with_options_and_proxy_and_trust_roots` respectively. Proxy
credentials and destination/proxy TLS identity remain scoped to the same
client pool while the configured timeout phases apply to its connections.

`HTTPClient.create(max_origins)` creates a reusable client with default timeout
values and returns a typed result. Use `HTTPClientOptions` to configure those
three phases:

```zirk
import { HTTPClient, HTTPClientOptions } from std.http;
import { stderr } from std.io;

fn main(): Void {
    match HTTPClientOptions.create(
        connect_timeout_ms: 5000,
        response_headers_timeout_ms: 12000,
        response_idle_timeout_ms: 20000,
        max_origins: 4,
    ) {
        Ok(options) => match HTTPClient.create_with_options(options) {
            Ok(client) => {
                _ = client.close();
                stderr.println("client closed");
            }
            Error(error) => stderr.println(error);
        }
        Error(error) => stderr.println(error);
    }
}
```

Use `request` to send a request through the client:

```zirk
import { HTTPClient, HTTPHeaders, HTTPMethod, URL } from std.http;
import { println } from std.io::stdout;

fn main(): Void {
    match HTTPClient.create(8) {
        Error(_) => println("client creation failed");
        Ok(client) => {
            match URL.parse("https://example.com/") {
                Error(_) => println("invalid URL");
                Ok(url) => {
                    mut empty: Array<Byte> = [];
                    match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {
                        Ok(response) => println(response.status_code());
                        Error(error) => println(error.to_string());
                    }
                }
            }
            _ = client.close();
        }
    }
}
```

A client owns its connection pools, DNS/TLS session state, optional cookie jar,
proxy policy, decompression configuration, and concurrency limits. Pool keys
include origin, proxy, TLS identity/configuration, and negotiated protocol so
authority or credentials cannot cross incompatible connections. Idle and total
connections, streams per HTTP/2 connection, queue time, and lifetime are
bounded. Closing the client cancels queued work and gracefully closes owned
connections.

### Chosen resolver

`client.use_resolver(resolver)` makes the client resolve host names through a
`DNSResolver` of [`std.net`](11-std-net.md#encrypted-resolvers), and no other
way, for the requests and WebSockets that have not started yet, including those
waiting for their turn. It drops the client's idle connections and needs consent
for the resolver's own origin. Its DNSSEC policy applies.

## Request bodies

One-shot requests and reusable-client requests accept a closed `HTTPBody`
variant. Exactly one body representation is selected when constructing the
value:

```zirk
HTTP.request_body(HTTPMethod.Put, url, HTTPBody.Text(message))
HTTP.request_body(HTTPMethod.Post, url, HTTPBody.Json("true"))
HTTP.request_body(HTTPMethod.Post, url, HTTPBody.Bytes(content))
HTTP.request_body(HTTPMethod.Post, url, HTTPBody.Form(fields))
HTTP.request_body(HTTPMethod.Post, url, HTTPBody.Multipart(parts, "zirk-boundary"))
HTTP.request_body(HTTPMethod.Post, url, HTTPBody.Stream(headers, producer))
client.request_body(HTTPMethod.Post, url, HTTPBody.Json("true"))
```

The variants delegate to the validated text, JSON, bytes, form, multipart, and
stream helpers. `HTTP.request_body` and `HTTP.request_named_body` support
standard and extension methods; `HTTP.post_body` is the POST convenience
wrapper. The lower-level `HTTP.request` and `client.request` APIs accept a byte
buffer and explicit headers; that payload is the `HTTPBody.Bytes` representation
and receives no additional encoding. Buffered JSON is validated before
connecting. The reusable
`client.request_body` supports text, JSON, bytes, form, multipart, and bounded
stream bodies; JSON is validated before connecting or reusing a pooled
connection. Streaming bodies use HTTP/1.1 chunked framing or HTTP/2 DATA frames,
copy each producer chunk into a one-slot backpressure queue, and run producer
callbacks on their owning Zirk tasks. A shared client can upload multiple
HTTP/2 streams concurrently. `HTTPClient.request_body_with_retries` can replay
a stream for an explicitly enabled safe-method retry; it starts the callback
again at index zero, so each index must produce the same bytes on every
attempt. The one-shot `HTTP.request_body` APIs do not retry uploads.

A stream can be larger than the memory: only the fragment on its way is kept.
The producer can wait, such as for a file that another client is sending, and
its time does not count. The other side has the idle limit of the client to take
each fragment, and its time to answer starts when the body ends. Some services
need to know the size before, here the one of a stored file:

```zirk
mut headers = HTTPHeaders.create();
headers.declare_body_size(file.size());
```

A producer that gives more or less than that size ends the request with
`HTTPError.Protocol`.

`HTTPBody` is the closed request representation shared by one-shot and reusable
clients. Its six variants make the encoding choice explicit; text, JSON, bytes,
form, multipart, and stream bodies cannot be combined on these APIs. Convenience
methods such as `HTTP.post`, `HTTP.post_json`, `HTTP.post_bytes`, `HTTP.post_form`,
and `HTTP.post_multipart` delegate to those validated paths. Lower-level
`HTTP.request` and `HTTPClient.request` remain byte-buffer APIs for callers that
need to supply explicit headers.

The request methods have no named body parameters such as `json:` or `text:`;
the `HTTPBody` variant names the encoding, so one request cannot carry two.
`HTTPBody.Json` validates and sends a JSON document; typed values can be
converted explicitly with `std.json.JSONCodec<T>`. `Text` is sent as UTF-8,
`Form` uses form URL encoding, `Multipart` takes a caller-supplied boundary, and
`Stream` does not require its content in memory and applies backpressure to its
producer.

A retryable request body must be replayable. Bytes, text, JSON, multipart, and
form values are replayable. `HTTPClient.request_body_with_retries` also accepts
a deterministic `HTTPBody.Stream` producer and restarts it at chunk index zero
for each attempt. It retries only `Transport` and `Timeout` for GET, HEAD,
OPTIONS, TRACE, and QUERY, up to three times; unsafe methods are rejected before
the request is sent.

## Headers

`HTTPHeaders` is case-insensitive for lookup while preserving valid values and
repeated fields in insertion order. It validates field names, rejects CR, LF,
NUL, and other forbidden bytes, and rejects protocol-owned framing fields such
as `Content-Length`, `Transfer-Encoding`, connection controls, and `Host`.

```zirk
inmut headers = HTTPHeaders.create();
_ = headers.add("accept", "application/json");
_ = headers.add("accept", "application/problem+json");
_ = headers.add("set-cookie", "session=first");
_ = headers.add("set-cookie", "theme=dark");

inmut content_type = headers.get("content-type");
inmut cookies = headers.get_all("set-cookie");
```

`HTTPResponse.try_with_headers(status, body, headers)` attaches this validated
collection to a bounded server response and returns typed status/body errors.
The native server validates the encoded header block again before sending it.
Pass the same collection to `HTTP.request` or `HTTP.request_named` to send
validated custom request headers.

`set` replaces the field's values, `add` appends one, `get` returns an optional
value, and `get_all` returns every value in wire order. The collection limits
itself to 256 fields and 64 KiB of combined name and value bytes. `set-cookie`
values remain separate and are never comma-joined. Use `add_sensitive` or
`set_sensitive` for application-defined credential fields. Their values remain
available to the transport but are redacted in runtime diagnostics and removed
when a redirect crosses origins. Replacing a marked field with ordinary `set`
does not clear its sensitivity mark.

Two low-level helpers are also exposed on `HTTPHeaders`:
`redirect_copy(same_origin, preserve_body)` returns a copy with known or
explicitly marked credentials removed for cross-origin replay and content
metadata removed when the body is discarded. The caller supplies the origin
and body decisions; normal client redirects apply this policy automatically.
`encode_for_transport()` returns the opaque bounded encoding used at the
runtime boundary. It is not an HTTP wire-format header block and should not be
sent or persisted by application code.

The protocol layer owns `Content-Length`, transfer coding, connection controls,
and HTTP/2 pseudo-fields. `HTTP.request` and `HTTP.request_named` send validated
caller headers while keeping those protocol-owned fields unavailable.

## Responses and body consumption

`HTTPResponse.protocol()` reports the negotiated version for HTTP calls and
`Unknown` for locally constructed responses. A received response also reports
`final_url()` and `redirects()`, a list of at most 20 `HTTPRedirectHop` values
with `method()`, `status()`, and `destination()`. `trace_json()` and the hop
renderings remove user information, redact query values, and omit fragments;
`final_url().as_string()` is the real URL. Call one of the explicit
`HTTPClient` history methods to receive an `HTTPRedirectResult`; its
`response()` returns the final response and `history()` returns up to 20
`METHOD status destination` entries; each normalized destination is capped at
8 KiB. `history_json()` serializes those redacted entries as a JSON array. The
helper removes URL user information, redacts the entire query
string, protecting unknown credential parameter names as well as known ones,
and discards URL fragments.
These entries contain no request headers or cookies. A response body is
consumed exactly once through one of:

Typed JSON decoding is available as `response.json<T>()` and as the top-level
`decode_json<T>(response)` function, with the same results and errors. The
client returns a bounded buffered body from
`HTTPResponse.bytes(): Result<Array<Byte>, HTTPError>` or decodes it through
`.text()`. Both consume the same body, so calling either after the other
returns `HTTPError.BodyConsumed`. Incremental reads use `read_chunk(max_bytes)`
on `HTTPResponse`; `HTTP.get_stream()` returns that same public type with a
task-owned network body. Calling `bytes()` or `text()` on a stream-backed
response consumes the remaining body once within the same size limit.
`HTTPResponse.stream()` transfers a buffered response body into the same chunk
reader and returns a stream-backed `HTTPResponse`; it releases the original
managed byte array after transfer. A second body operation returns
`HTTPError.BodyConsumed`.
`read_chunk(max_bytes)` returns `HTTPStreamChunk.Bytes(bytes)`,
`HTTPStreamChunk.End`, or `HTTPStreamChunk.Error(error)`. `max_bytes` must be
between 1 and 65,536; an out-of-range value returns
`HTTPStreamChunk.Error(HTTPError.InvalidArgument)` without consuming response
bytes. The same chunk enum is used by temporary upload range reads.
`HTTPStreamResponse` remains a compatibility alias for `HTTPResponse`; both
buffered and stream-backed responses use the same single-consumption type.

```zirk
response.text()
response.bytes()
response.json<User>()
response.stream()
```

Buffered readers enforce configured size limits. `text` validates the declared
or selected encoding; only UTF-8 is accepted. Typed JSON decoding
is available through `response.json<T>()` or `decode_json<T>(response)` and
uses strict JSON decoding. `stream` transfers body ownership to a bounded
asynchronous byte stream. A second body access returns
`HTTPError.BodyConsumed`.

Closing a response before consuming its body either drains only within a small,
safe bound or closes/resets the transport, preventing unbounded cleanup work and
pool poisoning.

For low-level SSE consumers, `HTTPResponse.read_sse_event_fields()` consumes
one event and returns `[event, data, last_event_id, retry_ms]` as strings; an
empty list marks end-of-stream, and a consumed or non-stream response returns a
typed error. `sse_heartbeat_count()` reports the cumulative comment-heartbeat
count observed by that response. Application code should normally use
`HTTPEventStream.next_event()` and `heartbeat_count()` instead.

## Status codes

`HTTPStatus` is an integer-backed enum. Every standard case carries its actual
wire code, so `HTTPStatus.Ok` corresponds to `200`, not the text `"OK"`.
Unknown extension codes remain representable and are not collapsed into an
unrelated standard case.

```zirk
inmut status = response.status_code();
if status == 200 { println("success"); }
else if status == 404 { println("missing"); }
else if status >= 500 { stderr.println(status); }
```

The properties `is_informational`, `is_success`, `is_redirect`,
`is_client_error`, and `is_server_error` derive from the numeric class.
Reason phrases are optional presentation metadata and never determine equality
or matching.

## Redirects

Redirects are never followed by ordinary request methods. Callers can opt in
with `HTTPRedirectPolicy.SameOrigin` or `Follow` on
`HTTPClient.request_following` for byte buffers, or `request_body_following`
for any `HTTPBody` variant. The default policy is `Never`; the hop limit
defaults to five and is capped at twenty. Each hop resolves exactly one
`Location`, rechecks the exact network consent, and rejects loops. `SameOrigin`
returns a cross-origin redirect response without following it. Cross-origin
requests remove known credential headers and preserve ordinary headers. A
`303` changes the method to GET, except HEAD, and drops the body and its content
metadata. Other supported redirect statuses preserve method and body. Stream
producers restart at chunk zero when replayed, so they must return the same
chunk for the same index. The `_with_history` methods report the followed hops
(see [Responses and body consumption](#responses-and-body-consumption)). One-shot
`HTTP.get_following` and QUERY helpers remain available for their respective
methods.

For replayable requests, `HTTPClient.request_with_retries` accepts buffered
bytes and `HTTPClient.request_body_with_retries` accepts any `HTTPBody` with an
explicit retry count from zero to three. Both retry only transport and timeout
failures for GET, HEAD, OPTIONS, TRACE, and QUERY. Asking either API to retry
POST, PUT, PATCH, DELETE, or CONNECT fails before the request is opened. Permission,
protocol, and cancellation errors are returned immediately, and HTTP status
codes do not trigger retries. Explicit proxy configuration is available through
`HTTPProxy` and `HTTPClient.create_with_proxy`. These two methods use the
built-in backoff; status-based retries and configurable delays are in
`request_with_retry_policy`.

## Cookies

A client keeps cookies only when asked: `enable_cookies()` gives it a private
in-memory jar, and `attach_cookie_jar(jar)` gives it one that the program owns.

`Cookie.create(name, value, ...)` validates the name, value, domain, path,
`__Host-` and `__Secure-` prefixes, and `SameSite=None`. A server reads
`request.cookies()` and `request.cookie(name)` and sets one with
`response.set_cookie(cookie)`.

`CookieJar.create()` returns a jar with `add(origin, cookie)`, `cookies()`
(metadata without values), `remove`, `clear`, `export_document`,
`import_document`, and `close`. The library writes nothing to storage: the
document is a string for the program to keep, and it contains cookie values.
Session cookies are exported only with `include_session: true`. Importing
applies the rules of received cookies, skips expired entries, never replaces or
shadows a `Secure` cookie with an insecure one, and changes nothing when any
entry is invalid or the document version is unknown. Renderings of cookies and
jars show no values.

```zirk
match CookieJar.create() {
    Ok(jar) => match jar.export_document() {
        Ok(document) => println("save this document privately");
        Error(error) => println(error.to_string());
    };
    Error(error) => println(error.to_string());
};
```

The jar implements domain, path, expiry, `Secure`, `HttpOnly`, `SameSite`,
prefix, and public-suffix rules. Secure cookies are never sent over plaintext
HTTP. Missing, empty, or non-absolute `Path` attributes use the request URL's
default path, including when a later repeated `Path` attribute is invalid
([RFC 6265, Sections 5.2.4 and 5.3](https://www.rfc-editor.org/rfc/rfc6265)).
Oversized `Path` and `Domain` attributes reject the cookie instead of keeping
an earlier, broader scope.
Repeated `Domain` attributes follow the last nonempty value; the final domain
is validated after parsing, so an invalid earlier value does not override a
later valid one. Domain names are canonicalized with IDNA before matching the
request host, so a Unicode domain attribute matches its equivalent punycode
host. Percent-escaped domain syntax is rejected rather than URL-decoded
([RFC 6265, Sections 5.1.2 and 5.2.3](https://www.rfc-editor.org/rfc/rfc6265)).
Redirect helpers recalculate cookie eligibility for each destination.

## Client certificates

`HTTPClient.create_with_identity(chain, key, origins, options, roots)` and
`create_with_identity_and_proxy` create a client that presents a DER
certificate chain to the listed exact `https://host[:port]` origins and to no
other peer, including after redirects and through proxies, over HTTP/1.1,
HTTP/2, and HTTP/3. An empty `roots` uses the platform trust store. Invalid
material, a key that does not match, or an origin with a path or wildcard is an
`HTTPIdentityError`. Clients with different identities share no connections or
TLS sessions.

`HTTPWebSocket.connect_with_client(client, url, origin, subprotocols)` applies
the same identity and trust roots to a WebSocket over HTTP/1.1 or HTTP/2. A
`wss` endpoint is written and listed as `https`. A client with a proxy or a
forced HTTP/3 protocol returns `HTTPError.Protocol`.

## Query, route, and form parameters

`request.query_parameters()` and `url.query_parameters()` return a `Result` with
the decoded `HTTPQueryParameters`. A missing value is `null`; a typed read such
as `get_int32` returns `HTTPParameter.Value`, `Absent`, or `Invalid`:

```zirk
fn page_of(request: HTTPRequest): Int32 {
    return match request.query_parameters() {
        Ok(query) => match query.get_int32("page") {
            HTTPParameter.Value(page) => page;
            _ => 1;
        };
        Error(error) => 1;
    };
}
```

Route parameters use `:name`, consistent with Zirk's established placeholder
syntax. The route handler receives them as `HTTPRouteParameters` and reads one
with `parameters.get("id")` or a typed read such as
`parameters.get_int32("id")`.

`HTTPFormData.create()` builds URL-encoded form bodies. Add each name/value pair
with `add`; duplicate names and insertion order are preserved. `add` returns a
typed error after 256 fields or 1 MiB of raw UTF-8 input. The encoder also
checks the final percent-encoded wire representation against the 1 MiB body
limit. `encode_urlencoded()` returns bytes that can be passed to `HTTP.request`
with the `application/x-www-form-urlencoded` content type. `HTTP.post_form(url,
form)` performs the encoding and supplies that content type automatically.

`HTTPFormData.parse(request)` parses URL-encoded form bodies. It
requires one `application/x-www-form-urlencoded` content type, accepts UTF-8,
decodes `+` and percent escapes strictly, preserves repeated fields in order,
and caps the field count at 256. The body is as large as the server accepts
(`max_body_bytes`). Invalid media types,
escapes, and UTF-8 return `HTTPError.Protocol`; excess body size returns
`HTTPError.BodyTooLarge`, and excess fields return `HTTPError.TooManyFields`.

```zirk
inmut outgoing = HTTPFormData.create();
_ = outgoing.add("q", "hello world");
_ = outgoing.add("tag", "a+b");
match HTTP.post_form(url, outgoing) {
    Ok(response) => println(response.status_code());
    Error(error) => report(error);
}
match outgoing.encode_urlencoded() {
    Ok(body) => {
        inmut headers = HTTPHeaders.create();
        _ = headers.add("content-type", "application/x-www-form-urlencoded");
        // Pass body and headers to HTTP.request(...).
    }
    Error(error) => report(error);
}

match HTTPFormData.parse(request) {
    Ok(form) => {
        inmut first_query = form.get("q");
        inmut all_tags = form.get_all("tag");
    }
    Error(error) => report(error);
}
```

`HTTPMultipartData.parse(request)` parses one `multipart/form-data` request
using its `boundary` parameter. It preserves part order and binary payload
bytes. `part_count()` reports the number of parts and `part(index)` returns an
optional `HTTPMultipartPart` with `name()`, optional `filename()` and
`content_type()`, and `bytes()`.
The whole body is as large as the server accepts (`max_body_bytes`). The parser
caps the part count at 256, each part's
header block at 16 KiB, and the boundary at 70 bytes. Header framing,
per-part media types, and disposition parameters are validated strictly. A
filename is untrusted metadata; Zirk does not interpret it as a path. Text before
the first boundary is ignored, as the format asks.

Nothing is written to the disk: the parts stay in memory, as the body does.
`bytes()` gives a whole part. To read a file little by little, a part with a
filename has `read_temporary_upload(offset, max_bytes)`, of 64 KiB at most per
read; `has_temporary_upload()` says whether the part has one. A read size outside
1..65,536 bytes or an offset past the part end returns
`HTTPStreamChunk.Error(HTTPError.InvalidArgument)`. After
`close_temporary_upload()`, which can be repeated, those reads return
`HTTPError.BodyConsumed`.

Streaming
request producers are available through the bounded `HTTP.request_stream`,
`HTTP.request_stream_named`, `HTTP.request_stream_result`,
`HTTP.request_stream_named_result`, `HTTP.post_stream`, and
`HTTPClient.request_body` with `HTTPBody.Stream` APIs. The result variants expose explicit producer cancellation and failure outcomes; one-pass
producers cannot be retried. A signed-approval compiled-Zirk loopback E2E on
macOS ARM64 and Linux ARM64 Docker verifies that cancelling the owning
structured task during upload aborts the incomplete request without sending
the terminal chunk. Buffered safe requests can use the opt-in
`HTTPClient.request_with_retries` policy.

`HTTPMultipartBuilder.create()` builds a binary-safe multipart body. Add up to
256 parts with `add(name, bytes, filename?, content_type?)`. Call
`encode(boundary)` to obtain bytes or `HTTP.post_multipart(url, builder,
boundary)` to send them with the matching content type. The boundary and part
metadata are validated and quoted safely, and a boundary that collides with
part framing is rejected; each part header is limited to 16 KiB and the final
encoded body to 1 MiB. This builder retains payloads in managed memory and
does not create files.

```zirk
inmut multipart = HTTPMultipartBuilder.create();
match multipart.add("avatar", image_bytes, "avatar.png", "image/png") {
    Error(error) => report(error);
    Ok(_) => match HTTP.post_multipart(url, multipart, "zirk-upload-2026") {
        Error(error) => report(error);
        Ok(response) => println(response.status_code());
    }
}
```

```zirk
match HTTPMultipartData.parse(request) {
    Error(error) => report(error);
    Ok(form) => {
        mut index: Int32 = 0;
        while index < form.part_count() {
            match form.part(index) {
                null => { }
                part => {
                    println(part.name());
                    inmut filename = part.filename();
                    inmut bytes = part.bytes();
                    println(bytes.length);
                }
            }
            index = index + 1;
        }
    }
}
```

## Servers and routing

The server uses `HTTPRouter` with an explicit listener. A
plain TCP server can serve a bounded number of requests:

```zirk
import { HTTPMethod, HTTPRouter, HTTPServer } from std.http;
import { println } from std.io::stdout;

inmut router = HTTPRouter();
match HTTPServer.bind("tcp://127.0.0.1:8080") {
    Error(error) => println(error.to_string());
    Ok(listener) => {
        _ = router.route(HTTPMethod.Get, "/users/:id", get_user);
        _ = router.route(HTTPMethod.Query, "/users", query_users);
        router.serve(listener, 100);
    }
}
```

`HTTPMethod.Get` and `HTTPMethod.Query` are enum cases, not language keywords.
Duplicate or ambiguous routes are configuration errors; registration order
must not silently change which structurally equivalent route wins. The bounded
TLS variant is `router.serve_tls(listener, max_connections)`; it leaves
listener ownership with the caller. `router.serve_and_close(listener,
max_requests)` and `router.serve_tls_and_close(listener, max_connections)` close
their listeners after the configured bound or a serving error. Use
`HTTPServer.bind_tls(endpoint, chain, key)` to create an HTTP-aware TLS
listener; ALPN negotiates HTTP/2 and falls back to HTTP/1.1. The chain and the
key are DER values or the bytes of PEM files, such as `fullchain.pem` and
`privkey.pem`: `HTTPServer.bind_tls(endpoint, [chain], key)`. A certificate or a
key that cannot be used is `HTTPError.InvalidServerIdentity`, and a key that
belongs to another certificate is `HTTPError.KeyMismatch`. `bind`, `bind_tls`
and `serve_http3` answer `HTTPError.AddressInUse` when another program has the
port. An expired certificate is not an error: read its dates with
`TLSCertificate`, in `std.net::tls`. `serve_tls` and
`serve_tls_once` handle one request per accepted connection. For HTTP/2-only
operation on an accepted TLS stream, use `router.serve_tls_many(stream,
max_requests)`: it admits the requested number of streams on one connection,
with at most eight active streams at a time, and sends graceful shutdown after
the final response. A peer disconnect while that final graceful close is being
written is treated as a completed disconnect. The connection is allowed five
seconds to drain; if streams remain, the connection is dropped and the call
returns `HTTPError.Timeout`. It requires negotiated `h2`; it returns a protocol error
if TLS selected HTTP/1.1. For long-lived plain or TLS service, use
`router.serve_forever(listener)` or `router.serve_tls_forever(listener)`.
Both accept connections until the owner task is cancelled, each on its own
task; task cleanup releases the listener.

A handler has the conceptual form:

```zirk
import { HTTPRequest, HTTPResponse, HTTPRouteParameters } from std.http;

fn get_user(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse {
    return HTTPResponse.from_text(200, "user");
}

fn main(): Void { }
```

Returning `HTTPResponse` directly is lifted into the expected successful result.
Route handlers run on their owning Zirk task. HTTP/2 framing and flow control
run on the native reactor, with bounded request transfers to that task.
A server with a few connections runs that reactor on the thread of its handlers
while no handler is running. With more connections a native thread takes it
over, and on a machine with four processors or more a second one shares the
kept HTTP/1.1 connections without TLS. This needs no configuration.
HTTP/2 route handlers run in independently cancelable child tasks, bounded to
eight per connection in `serve_tls_many` and 100 in the methods that keep
connections. Disconnect and drain cancellation propagate to those
tasks at cooperative safe points. An uncaught `Throwable` from a route or
middleware becomes a generic `500 Internal Server Error` response; exception
messages and stack traces are not sent to the client. The request is cleaned
up and the finite server continues to its next admitted request. CPU-only
handlers still cannot be preempted before a cooperative safe point.

An HTTP/3 request takes one of the server's handler places once its body is
complete. Bodies that arrive or wait for their handler share a budget of 128 MiB,
counted after decoding, of which one connection may use 32 MiB; a request over it is answered with 503. The peer must
take a response at 16 KiB per second on average, not counting the time the
handler needs to produce it. When half of the handshake places are in use, new
peers must first prove their address, and one IPv4 address or IPv6 /64 network
may hold a quarter of them.

### Routes on several threads

A server uses the other processors of the machine for the routes that take long
to answer, without configuration. A request goes to another thread when all of
this holds:

- The compiler proved that the function of its route depends on nothing that
  another request changes, and needs no file, connection, task, or lock.
  `zirk info FILE --routes` tells which routes these are and what keeps each of
  the others on the thread of the program.
- The function usually takes 50 microseconds or more. The server measures each
  route as it runs, so one that becomes short comes back.
- More than one connection is open, or the function usually takes a millisecond
  or more.
- The machine has two processors or more.

Every other request is answered on the thread of the program, where a short one
is faster. Answers, errors, and time limits are the same in both places.

When also what runs around the routes depends on nothing that a request changes,
which the first line of `zirk info FILE --routes` tells, the server answers the
whole request away from the program: the middleware, the search of the route, and
the short functions run on the thread that received the request. This holds for
HTTP/1.1 without TLS, on a machine with two processors or more. Lines printed to
the console by several requests may then come in any order, and each line stays
whole. A route that needs the program still runs there, one request at a time.

The compiler tells apart the fields of an object, and the objects that a request
makes from the ones that it shares. A route may keep its application in a scope
of its own and write in the scope; only writing in the application, or reading
there what something else writes, keeps it on the thread of the program:

```zirk
class App {
    inmut title: String = "shop";
    mut orders: Int32 = 0;
}

class Scope {
    inmut app: App;
    mut steps: Int32 = 0;
    construct(app: App) { this.app = app; }
}

fn title(app: App): String {
    inmut scope = Scope(app);
    scope.steps += 1;
    return scope.app.title;
}

fn order(app: App): Int32 {
    app.orders += 1;
    return app.orders;
}
```

A route that calls `title` can go to another thread. One that calls `order`
cannot, and does not stop the first one. A route that runs a function kept in a
variable, a field, or a list is judged by every function of that type that the
program makes before serving, or that the route makes itself.

`max_handler_tasks` counts the handlers on other threads too, so set
it to 1 to run one handler at a time, or to at least the number of processors to
use them all. In a server that runs in a browser, every handler runs on the
thread of the program.

### Ending a server

When the program receives `SIGINT`, `SIGTERM`, or the `SIGHUP` that closing its
terminal sends, each of its servers stops
accepting, closes the connections that are waiting for a request, and finishes
the requests in progress. Only after the last server has ended are the tasks of
the program cancelled, so a request can still use them. That includes the task
that serves: put what has to run at the end in a `finally` block around the
serving call.

A request that is not finished within `drain_timeout_ms`, or shortly before the
shutdown bound of the program, is cancelled and its connection closes. That bound
is 5 seconds from the signal; `App.set_shutdown_grace(20s)` at the start of the
program changes it. A second signal ends the program at once.

`HTTPServerControl.request_shutdown()` does the same for one server without
ending the program.

### Requests without a server

`HTTPRequest.create` makes a request that no client sent. Give it to
`router.dispatch` to test an application without a port or a permission:

```zirk
import { HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter } from std.http;
import { stdout } from std.io;

fn health(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse {
    return HTTPResponse.from_text(200, "ok");
}

fn main(): Void {
    mut router = HTTPRouter();
    _ = router.route(HTTPMethod.Get, "/health", health);
    match HTTPRequest.create(HTTPMethod.Get, "/health") {
        Ok(request) => stdout.println(router.dispatch(request).status_code());
        Error(_) => stdout.println("invalid request");
    }
}
main();
```

Headers and body are optional. The request follows the rules of a received one:
the target starts with `/` and has its special characters encoded, the body has
at most 16 MiB, and `QUERY` needs one `Content-Type`. It has no `Host` header,
because `HTTPHeaders` does not accept it. `Content-Encoding` is not accepted
either, because the body is the one that the handler reads.

`request.client_address()` is the address of the other end of the connection,
without its port. Behind a proxy, such as the load balancer of a cloud, it is the
one of the proxy. When every request goes through it, call
`request.trust_proxies()`, or `trust_proxies(2)` with two of them: then it is the
address that the first one saw, from `X-Forwarded-For`. Without that many
addresses in the header nothing changes. Never call it in a server that clients
can reach directly, because they can write the header. Here it is null, unless
`client_address` gives one.

### Receiving large files

A route receives its body whole, up to the `max_body_bytes` of the server.
`route_upload` is for the files that are too large for that: its handler reads a
`multipart/form-data` body part by part, while it arrives.

```zirk
import { HTTPError, HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPStreamChunk, HTTPUpload } from std.http;

fn receive_video(
    request: HTTPRequest,
    parameters: HTTPRouteParameters,
    upload: HTTPUpload,
): Result<HTTPResponse, HTTPError> {
    mut size: UInt64 = 0;
    while true {
        match upload.next_part() {
            Error(error) => { return Error(error); }
            Ok(part) => {
                if part == null { return Ok(HTTPResponse.from_text(201, size.to_string())); }
                mut more = true;
                while more {
                    match part.read() {
                        HTTPStreamChunk.Bytes(bytes) => { size += bytes.length; }
                        HTTPStreamChunk.End => { more = false; }
                        HTTPStreamChunk.Error(error) => { return Error(error); }
                    }
                }
            }
        }
    }
    return Ok(HTTPResponse.from_text(201, size.to_string()));
}

fn main(): Void {
    mut router = HTTPRouter();
    _ = router.route_upload(HTTPMethod.Post, "/videos", 2147483648, receive_video);
}
```

- The third value is the largest body of that route, in bytes. It replaces
  `max_body_bytes`, which still holds for the other routes. A value of 0 is
  `HTTPRouteError.InvalidUploadLimit`.
- Middleware and the steps of `add_step` run before any of the body is received,
  so that a request without permission is refused first. `request.body()` is
  empty in such a route.
- Only what is being read is in memory. Nothing more is asked of the client until
  the handler reads, so a slow handler slows the client down.
- The parts come in the order of the form, and only the last one can be read: an
  earlier one gives `HTTPError.BodyConsumed`. What is not read of a part is
  skipped. `part.filename()` is what the client wrote, and never a path.
- A handler that gives an error is answered with 413 for a body or a number of
  parts over the limit, 408 for a client that stops, 400 for a form that is not
  valid or ends early, and 500 for any other. With `on_rejection`, its function
  writes that answer.
- A client may send nothing for 30 seconds at the most, and must keep an average
  of 1 KiB per second. `handler_timeout_ms` counts only the time that the handler
  takes between two reads, not the time that the client takes to send.
- Half of `max_handler_tasks` can receive these bodies at the same time, from 16 to
  256: 256 without configuration, and fewer in a container with less than 512 MiB.
  The next one is answered with 503, and the other
  handlers stay free for the rest of the requests.
- The parts that the handler takes whole are in memory, and count in
  `max_body_memory_bytes`. When there is no room in 30 seconds, the handler gets
  `HTTPError.Overloaded`, which is answered with 503.
- A body with a `Content-Encoding` is answered with 415.
- In a request of `HTTPRequest.create`, the body is already in memory and the
  handler reads it in the same way.

`part.store()` writes a part to a temporary file, and gives an `HTTPStoredFile`
with `path()`, `size()` and `read(offset, max_bytes)`:

```zirk
match part.store() {
    Ok(stored) => {
        _ = File.move(Path.of(stored.path()), Path.of("videos/1.mp4"), replace: false);
    }
    Error(error) => { return Error(error); }
}
```

- The file lasts as long as the request. What you do not move goes away with it,
  also when the client leaves. If the process ends abruptly, the next one that
  stores a file removes what it left.
- It is in a folder of the temporary directory of the system, which `TMPDIR`
  changes, that only the user of the program can use. Reading and moving it needs
  no permission; the destination needs `filesystem.write`.
- `part.store("videos/")` writes it in that folder instead, with a name that
  nobody else has. It needs `filesystem.write` there, and creates the folder if it
  is missing. `stored.keep()` leaves the file there when the request ends; without
  it, it goes away too. What such a file has of a process that ended abruptly is
  not removed.
- A full disk gives `HTTPError.Storage`, which is answered with 507.
- In a container the temporary directory can be memory, as in Cloud Run, and then
  a file takes as much memory as its size. There, read a large part and send it on
  instead.

## Response construction

The current public constructors are:

```zirk
HTTPResponse.from_bytes(200, body)
HTTPResponse.from_text(201, "Created")
HTTPResponse.from_json(200, { status: "ok", count: 3 })
HTTPResponse.from_json_text(200, serialized_json)
HTTPResponse.try_with_headers(200, body, headers)
```

`from_text` and `from_json` set their matching `Content-Type`. The
`try_from_*` constructors validate the status range and buffered-body limit;
JSON serialization and syntax validation remain the caller's responsibility.
Use `try_with_headers` to attach a validated repeated-header collection.
`response.add_header(name, value)` adds one header to a response that already
exists, which is what a middleware needs. It checks the name and the value like
`HTTPHeaders.add`, and rejects `Set-Cookie`, which goes through `set_cookie`.

`response.set_header(name, value)` replaces the headers with that name, and
`response.set_status(code)` changes the status. It gives `HTTPError.InvalidStatus`
for 204, 205 or 304 when the response has content.

For a JSON body, write a regular object literal. Keys and values are Zirk
expressions; an interpolated quoted key is converted to its string value:

```zirk
inmut key = "status";
HTTPResponse.from_json(200, {
    "{key}": "ok",
    count: 3
});
```

Use `HTTPResponse.from_json_text` only when the application already has a JSON
document string. `HTTPJsonSerializable<T>` remains available for typed codec
integration.

For a streamed server response, use
`HTTPResponse.from_stream(status, headers, producer)`. The producer receives a
zero-based `UInt64` chunk index and returns one `Array<Byte>`; an empty array
marks end-of-stream. Each chunk is capped at 64 KiB. The producer runs on the
owning Zirk task. HTTP/1.1 writes chunks incrementally, and HTTP/2 queues at
most one native chunk while waiting for flow control. This bounds buffering
without imposing a total response-size limit on a stream. Client-side
`HTTPResponse.stream()` is a separate operation that transfers a buffered
one-shot body to the streaming reader.

## Middleware

Middleware is installed on an `HTTPRouter`:

```zirk
fn logging(request: HTTPRequest, next: HTTPNext): HTTPResponse {
    println(request.method());
    inmut response = next.proceed(request);
    return response;
}

_ = router.add_middleware(logging);
```

Middleware runs in registration order on parsed requests, including requests
that later produce 404 or 405. Responses unwind in reverse order. A middleware
can return early or transform the downstream response. `HTTPNext.proceed`
invokes its continuation at most once; later calls return a bounded 500
response and do not run the downstream handler again. A router accepts at most
256 middleware entries; later registrations return
`HTTPRouteError.MiddlewareLimit`. Handler and middleware cancellation are
cooperative and verified at task safe points. Use `router.route_result` for a
route that returns `Result<HTTPResponse, HTTPError>`, or
`router.add_middleware_result` for result-returning middleware. An `Error`
becomes a generic 500 response without exposing the error value; the listener
continues serving later requests. Decorator-based middleware and strict
preemption of CPU-only work remain future work.

A step that belongs to one generated route implements `HTTPRouteStep`, whose
`run(request, next)` works like a middleware and is an object the application
injects. `HTTPModule.create(module)` creates the objects of an application once:
its `routes()` are the generated routes that the module reaches, ready for
`HTTPRouter.register_route_table`, and its `step(class)` is an injected
`HTTPModuleStep` that `HTTPRouter.add_step` runs around every request. Its
`service(class)` returns the object that the routes use, of a provider or a
controller of the module or of one that it imports; it throws
`InvalidArgumentError` for any other class, and for one that each request
creates.
`document()` is the OpenAPI document of its routes, or null when the module does
not ask for it. `HTTPRouter.add_route_step(step, stage)` runs a step only in the
routes: with `HTTPRouteStage.Before` before the parameters are read, and with
`HTTPRouteStage.Around` around the handler, once they are valid. There
`request.route()` is an `HTTPRouteInfo` with the `method()`, the declared
`path()` and the `metadata(name)` of the route; it is null until the router
chooses one.
`HTTPModuleRoutes.of(module)` returns only the routes. Both accept a second
argument, a function that receives an `HTTPModuleEvent` for each module and each
object while the application starts; an `HTTPModuleError` names the object that
could not be created. They are for frameworks
built with decorators; see
[decorator semantics](../../DECORATOR_SEMANTICS.md).

`HTTPRouteHandler.invoke(request, values)` calls one stored route callback with
the supplied ordered parameter values. `HTTPMiddleware.invoke(request, next)`
calls one middleware callback directly. Normal applications should register
these with `HTTPRouter`, which owns path matching, parameter decoding,
registration order, and the continuation chain.

## Compression and representation limits

The native client advertises `br`, `gzip`, and `deflate` when the
caller does not provide `Accept-Encoding`. It incrementally decodes up to four
stacked `Content-Encoding` layers, in reverse order of application, on a Tokio
worker and removes `Content-Encoding` and `Content-Length` before returning the
response. A caller-supplied `Accept-Encoding` is validated, and a response
using a coding with quality zero fails with `HTTPError.Protocol`. Compressed
input and expanded output are each limited to 16 MiB; expansion of the whole
stack is also limited to 1000:1. Both limits apply to what every coding layer
produces, not only the last one. Decoded chunks pass through a two-item bounded
queue, and each worker iteration yields after at most 64 KiB of output.
Synchronous codec polling has a cumulative two-second CPU budget per body.
Invalid and unsupported codings fail closed.

The server negotiates `gzip` and `deflate` for buffered responses up to 16 MiB,
compresses on a Tokio worker, adds `Vary: Accept-Encoding`, and drops the
original `ETag` and `Content-Length` before Hyper writes the encoded
representation. It also compresses streaming channel and producer responses
incrementally, with one input fragment and two output fragments queued at a
time. Generated producers continue to run on their owning Zirk task; the codec
runs on Tokio workers. It does not encode with `br`, which costs about a
hundred times the work of `gzip` for responses a sixth smaller; a client that
accepts only `br` gets the response uncompressed. A request without
`Accept-Encoding` gets the response uncompressed, and so does a buffered
response under 512 bytes unless the client forbids identity. The codec applies
a cumulative two-second CPU budget per body, excluding async waits. It returns
an empty 406 response when identity is forbidden and no supported coding is
acceptable. The server incrementally decodes stacked `Content-Encoding` layers
on incoming requests before dispatching them, over HTTP/1.1, HTTP/2 and HTTP/3,
with the same compressed, expanded, ratio, time and queue bounds; receiving and
decoding a request body share one 60-second deadline.
Invalid or truncated coding data fails with a typed protocol error, and a server
answers `400` to it, or `415` to a coding it does not know; byte-limit
and expansion-ratio violations fail with a typed body-limit error.

## Proxies, caches, and retries

Proxy use is explicit per-client configuration through `HTTPProxy.create(URL)`
and `HTTPClient.create_with_proxy`. Use
`HTTPClient.create_with_proxy_and_trust_roots(proxy, roots)` when a proxied
HTTPS client must use caller-supplied roots; those roots authenticate HTTPS
proxy and destination TLS peers independently by their own hostnames. The
client supports HTTP and HTTPS forward proxies: HTTP requests use
absolute-form targets, and HTTPS uses CONNECT followed by destination TLS.
`HTTPProxy.address()` returns the configured proxy URL without exposing its
separately stored credentials.
Both proxy and destination origins require separate network authority and are
checked for every request. Basic proxy credentials may be supplied through
`HTTPProxy.create_authenticated(URL, SecretString)`. Credentials are accepted
for loopback HTTP proxies or any HTTPS proxy; remote cleartext HTTP proxies are
rejected. For HTTPS destinations through an HTTPS proxy, proxy authorization is
sent inside the proxy TLS connection and is not forwarded through the
destination TLS tunnel. Credentials are not accepted in the proxy URL, and
formatting of the stored authorization value is redacted.
An approved compiled-Zirk loopback test verifies authenticated HTTPS-proxy
`CONNECT`, authenticates both TLS peers with explicit roots, and keeps the
proxy credential out of the destination tunnel.

Caching is opt-in through `HTTP.get_cached(url)` or
`HTTP.request_cached(method, url, body, headers)`. The native client
keeps a bounded process-local cache partitioned by the approved project and
manifest. It stores complete GET, HEAD, or QUERY responses with explicit
freshness from `Cache-Control: max-age` or a valid `Expires` date (using
`Date` when present and the response receipt time otherwise),
matches `Vary`, updates `Age`, and refuses authenticated/cookie requests,
`Set-Cookie`, request fields marked sensitive, response `no-store`/`no-cache`,
and `Vary: *`. Cache keys include all `Content-*` request metadata; QUERY keys
therefore distinguish identical body bytes sent with different encodings or
media types. Stale entries revalidate with `ETag` or
`Last-Modified`; a `304 Not Modified` refreshes cached metadata while returning
the stored representation. Request `no-cache` also forces validation. A cache
miss with request `Cache-Control: only-if-cached` returns a local `504` without
contacting the origin; malformed cache directives fail closed. Other methods
passed to `request_cached` are sent normally and never stored. Ordinary
`HTTP.get` and `HTTP.request` never read or write this cache.

The cache follows a conservative subset of [RFC 9111](https://www.rfc-editor.org/rfc/rfc9111.html)
and applies QUERY cache identity from [RFC 10008](https://www.rfc-editor.org/rfc/rfc10008.html).

Retries are opt-in, bounded to four attempts, and restricted to transport or
timeout failures for safe, idempotent methods with replayable buffered bodies.
The wait before each retry uses a client-handle phase over an exponentially
growing window capped at 400 ms. `Timer.sleep` yields cooperatively, so task
cancellation can interrupt the wait. `request_with_retries` does not retry
response statuses. POST and other unsafe methods are rejected when a nonzero
retry count is requested.

To retry statuses, create
`HTTPRetryPolicy.create(statuses, max_attempts, initial_delay_ms, max_delay_ms)`
and call `client.request_with_retry_policy(method, url, body, headers, policy)`.
Only safe methods are accepted; others return `HTTPError.UnsupportedMethod`
before anything is sent. The delay doubles from the initial value up to the
maximum. A `Retry-After` in seconds or as a date replaces it, up to the maximum.
The wait is cancellable. When the attempts run out, the last response is
returned.

## SSE

The library includes a demand-driven client. `next_event()` reads only
until one complete event is available, so consumers control backpressure:

```zirk
match HTTPEventStream.connect(url) {
    Ok(events) => {
        loop {
            match events.next_event() {
                Ok(poll) => match poll {
                    HTTPEventPoll.Event(value) => println(value.data());
                    HTTPEventPoll.End => { break; }
                }
                Error(error) => {
                    stderr.println(error);
                    break;
                }
            }
        }
        _ = events.close();
    }
    Error(error) => stderr.println(error);
}
```

`HTTPEvent` exposes `event_type()`, `data()`, `last_event_id()`, and
`retry_ms()`. `HTTPEventStream.heartbeat_count()` reports the cumulative number
of SSE comment lines observed while reading through the latest event. The
parser handles fragmented LF/CRLF input, multiline data, comments (heartbeats),
persistent reconnect IDs, and retry metadata within fixed line and event bounds.
`HTTPEventStream.reconnect(url, last_event_id)` starts a manual request with the
validated `Last-Event-ID` header. `connect_with_reconnect(url)` automatically
reconnects after EOF or transport/timeout errors, waits according to the latest
valid `retry:` field (3 seconds initially), and sends `Last-Event-ID` when it
is non-empty. Initial network failures are retried too. Delays above
2,147,483,647 milliseconds saturate to that limit. Its timer is cancellation-safe; permission and protocol errors
remain visible, and `204 No Content` closes the stream permanently.
`close()` disables future retries. Closing or canceling the
consumer closes its response. For server-side SSE output, use
`HTTPResponse.from_sse_stream(producer, heartbeat_ms?)`. The response sets
`Content-Type: text/event-stream; charset=utf-8`; return one complete UTF-8
SSE frame per chunk and an empty array at EOF. The optional heartbeat interval
defaults to disabled and accepts values from 1,000 to 3,600,000 milliseconds.
The native reactor emits `: keep-alive` comment frames only while the producer
is inactive, through the same bounded channel used for data. Completion,
disconnect, and cancellation stop the timer. The producer remains on its
owning Zirk task; HTTP/2 queues at most one native chunk while waiting for flow
control. Runtime transport tests verify HTTP/1.1 producers stall when a live peer stops
reading for both identity and gzip responses, and that disconnect releases the
producer capture root. A
compiled-Zirk loopback E2E verifies a configured heartbeat between
two events, the disabled default, and rejection of intervals below one
second and above one hour on macOS aarch64 and Linux ARM64 Docker.

## WebSocket

> **Availability:** `HTTPWebSocket` provides bounded HTTP/1.1 and TLS HTTP/2
> extended CONNECT (RFC 8441) clients, plus an opt-in HTTP/3 client using
> RFC 9220 extended CONNECT when the runtime is built with its `http3` feature.
> The server supports HTTP/1.1 and TLS HTTP/1.1 or HTTP/2. Supported
> transports provide typed messages, origin/subprotocol policy, and close
> handshakes.

The server accepts one already-authorized TCP or TLS stream and runs its
callback on the task that owns that stream. It accepts upgrades only at the
exact configured path, checks the request Origin against an exact normalized
allowlist (missing Origin is denied by default), and selects the first offered
subprotocol in server preference order. The callback's `HTTPWebSocket` is
task-owned; if it returns without closing the session, the runtime completes a
bounded close handshake. `max_messages` must be between 1 and 1,024.

```zirk
import { HTTPServer, HTTPWebSocket, HTTPWebSocketMessage } from std.http;
import { TCPListener } from std.net::tcp;

fn echo_one(socket: HTTPWebSocket): Void {
    match socket.receive() {
        Ok(message) => {
            match message {
                HTTPWebSocketMessage.Text(value) => {
                    _ = socket.send(HTTPWebSocketMessage.Text(value));
                }
                _ => { }
            }
        }
        Error(_) => { }
    }
}

fn serve_one(listener: TCPListener): Void {
    inmut origins: List<String> = List();
    origins.add("https://app.example");
    inmut protocols: List<String> = List();
    protocols.add("zirk.echo.v1");
    match listener.accept() {
        Ok(stream) => {
            _ = HTTPServer.serve_websocket_once(
                stream, "/socket", origins, protocols, 8, echo_one,
            );
        }
        Error(_) => { }
    }
}

fn main(): Void { }
```

Use `HTTPServer.serve_tls_websocket_once` for an accepted `TLSStream`. When
TLS negotiates HTTP/2, it accepts RFC 8441 extended CONNECT; otherwise it uses
the HTTP/1.1 upgrade contract. A client sends extended CONNECT only after the
server advertises `SETTINGS_ENABLE_CONNECT_PROTOCOL`. Bind and accept still
require the exact endpoint consent under `network.listen`.

The client requires saved consent for its exact destination under `network.connect`, just like
other HTTP clients. Its message type preserves the distinction between text,
binary, Ping, Pong, Close, and end of stream:

Incoming Ping frames are exposed to the application and receive an automatic
protocol Pong. Applications should not send a second Pong for the same Ping.

```zirk
import { HTTPError, HTTPWebSocket, HTTPWebSocketMessage, URL } from std.http;
import { stderr } from std.io;
import { println } from std.io::stdout;

fn show_message(message: HTTPWebSocketMessage): Void {
    match message {
        HTTPWebSocketMessage.Text(value) => println(value);
        HTTPWebSocketMessage.Binary(bytes) => println(bytes.length);
        HTTPWebSocketMessage.Ping(bytes) => println("ping {bytes.length}");
        HTTPWebSocketMessage.Pong(bytes) => println("pong {bytes.length}");
        HTTPWebSocketMessage.Close(code, reason) => {
            println(code);
            println(reason);
        }
        HTTPWebSocketMessage.End => println("end");
    }
}

fn receive_message(result: Result<HTTPWebSocketMessage, HTTPError>): Void {
    match result {
        Ok(message) => show_message(message);
        Error(error) => stderr.println(error);
    }
}

fn use_websocket(url: URL): Void {
    match HTTPWebSocket.connect(url) {
        Ok(socket) => {
            _ = socket.send(HTTPWebSocketMessage.Text("hello"));
            receive_message(socket.receive());
            _ = socket.close();
        }
        Error(error) => stderr.println(error);
    }
}

fn main(): Void { }
```

`connect_with_options(url, origin, subprotocols)` optionally sends a normalized
HTTP(S) Origin (or `"null"`) and a bounded list of unique subprotocol tokens;
the server may select only a protocol offered by the client. Origin and
subprotocol validation happens before network access. The client reassembles
fragmented messages and validates UTF-8, masking, control frames, message
limits, and the closing handshake. Both inbound and outbound messages are
limited to 16 MiB, including the aggregate size of fragmented inbound messages.
The compiled-Zirk loopback test verifies that a 16 MiB + 1 outgoing message
returns `BodyTooLarge` without reaching the peer. Runtime loopback tests verify
that the client and server each reject a 16 MiB fragment followed by one
additional byte as `BodyTooLarge`, before delivering the message. Other tests
verify that the server rejects a disallowed Origin before dispatch, chooses the
preferred offered protocol, dispatches a session on its owner task, and closes
cleanly. A raw HTTP/1.1 upgrade missing `Connection: Upgrade` receives 400.
The TLS server E2E verifies an oversized binary message returns
`BodyTooLarge`, and the message-count limit initiates a 1001 close. An
independent Hyper peer verifies TLS negotiation, RFC 8441 extended CONNECT,
subprotocol selection, a text echo, and the WebSocket close handshake. The
native WebSocket client negotiates HTTP/2 over TLS, waits for
`SETTINGS_ENABLE_CONNECT_PROTOCOL`, validates the response and selected
subprotocol, and ties the connection driver to the socket lifecycle. Runtime
loopback tests verify text/binary exchange, automatic Ping/Pong, close cleanup,
and that a peer without the setting receives no extended CONNECT request. The
full-workspace native matrix on 2026-10-20 also passes on Windows x86_64 and
Linux x86_64, in addition to macOS ARM64 and Linux ARM64.
`connect_with_trust_roots(url, roots_der, allow_tls12)` and
`connect_with_options_and_trust_roots(url, origin, subprotocols, roots_der,
allow_tls12)` allow applications to supply bounded DER trust roots instead of
platform roots. A compiled-Zirk macOS loopback E2E verifies TLS certificate
validation with a caller-provided root, ALPN negotiation, RFC 8441 extended
CONNECT, Origin and subprotocol negotiation, text exchange, and close. The
baseline passes the native full-workspace matrix on all four
supported targets. A client created with a TLS
identity presents it for WebSocket too.

`close()` sends a normal close handshake. `close_with(code, reason)` validates
the application-selected close code and UTF-8 reason, sends the close frame,
and waits for the peer's close response within the close timeout.

`connect_http3(url, origin, subprotocols)` forces RFC 9220 WebSocket over
HTTP/3. It requires an `https` URL, the same exact-origin network consent as
other HTTP clients, TLS 1.3, and the runtime's optional `http3` feature. The
runtime validates the negotiated subprotocol and keeps the QUIC/H3 driver alive
for the WebSocket session. A runtime loopback peer verifies the extended
CONNECT `:protocol = websocket` handshake and bidirectional frame exchange.
`connect_http3_with_trust_roots(url, origin, subprotocols, roots_der)` replaces
system trust with the provided bounded DER certificate roots. It always uses
TLS 1.3; TLS 1.2 cannot be enabled for HTTP/3. Protocol fallback is not exposed
by these explicit HTTP/3 methods. Servers can expose one RFC 9220 session with
`HTTPServer.serve_http3_websocket_once(endpoint, certificate_chain_der,
private_key_der, path, allowed_origins, protocols, max_messages, handler,
allow_missing_origin, idle_timeout_ms)`. The endpoint uses the explicit UDP
bind grant and TLS 1.3; the handler owns the session on its Zirk task. Path,
Origin, and subprotocol policy are checked before the callback. The compiler
build fixture verifies this method lowers to its runtime ABI. Two separately
compiled Zirk programs have also completed an HTTP/3 WebSocket echo and close
handshake on macOS ARM64 with the `http3` runtime feature. The checked-in
`scripts/test-http3-websocket-public-api.py` reproduces the exchange and tests
both directions against independent `aioquic` 1.7.0 client and server peers;
it also verifies Zirk HTTP/3 GET and QUERY requests against the independent
server, including the query body and content type. CI installs the pinned
test-only peer and runs it on each native matrix target.
The runtime loopback test also covers the server codec, bidirectional messages,
and close lifecycle through the adapter. The independent peer test verifies
that an unapproved Origin receives `403` before the Zirk handler runs.
These are historical interoperability results. Current per-target CI evidence
and known cleanup limitations are tracked in the
[feature-status catalog](../../init/ZIRK_FEATURE_STATUS.md).

## Protocol versions

The server supports HTTP/1.1, HTTP/2 chosen with TLS ALPN or, without TLS, by
prior knowledge in the methods that [keep connections](#kept-connections),
and opt-in bounded HTTP/3 listeners.
`serve_tls_many` handles a caller-bounded number of multiplexed streams on one
accepted HTTP/2 TLS connection and gracefully shuts it down after the final
response. Handlers run in separate Zirk tasks on the same executor, up to the
eight-stream admission limit; a compiled-Zirk loopback test verifies two
handlers overlap on macOS aarch64 and Linux ARM64. Controlled long-lived
listener admission is available through `HTTPServerControl`; the compatibility
`serve_http3` entry point remains finite and stops after its configured request
bound. Historical interoperability runs passed the complete fixture on macOS,
Linux, and Windows; see the [feature-status
catalog](../../init/ZIRK_FEATURE_STATUS.md) for current evidence and limits.

HTTP/3 client and listener APIs are available only when the native runtime is
built with the optional `http3` feature. An `HTTPClient` retains at most one
HTTP/3 session per configured origin and uses independent streams for
concurrent requests. Focused loopback tests verify concurrent streams share
one connection and sequential requests reuse the same pool connection.
Automatic HTTP/3 negotiation and pre-response fallback are implemented for
direct HTTPS, and the independent-peer fixture covers automatic fallback to
HTTP/1.1. Explicit HTTP/3 methods do not fall back. `HTTPServerControl`
supports externally requested listener shutdown; the server drains active
handlers up to its configured deadline, then requests cooperative task
cancellation. A CPU-only handler can exceed that deadline until it reaches a
cancellation safe point. Per-stream disconnect cancellation remains limited
by the current synchronous handler contract. Independent-peer interoperability
has historical passes on macOS, Linux, and Windows; see the [feature-status
catalog](../../init/ZIRK_FEATURE_STATUS.md) for current evidence. The finite
HTTP/3 listener
admits connections concurrently with at most 16 QUIC handshakes in flight. It
dispatches at most four active request streams across the listener to separate
Zirk handler tasks on the owning executor and cancels pending handshakes when
the configured request limit is reached. At the existing 16 MiB per-body
limit, buffered request and response vectors are capped at 128 MiB per
listener, in addition to Quinn's transport windows.

HTTP/3 client sessions currently connect directly to the approved origin. In
`Auto` mode, configuring an ordinary HTTP(S) forward proxy bypasses QUIC and
uses the proxy through HTTP/2 or HTTP/1.1. Forcing `HTTP3` with that proxy
returns `HTTPError.Protocol`; MASQUE and CONNECT-UDP proxying are not
implemented. The independent-peer test also verifies that an oversized HTTP/3
response field section is rejected with a typed protocol error.

## Browser execution

The browser facade provides buffered `HTTP.get`, `HTTP.head`, `HTTP.query`,
`HTTP.query_with_content_type`, `HTTP.post`, `HTTP.post_json`,
`HTTP.post_bytes`, and `HTTP.request` through `BrowserApi.runWithFetch`. Each
call receives a Fetch function, an explicit
JSON origin allowlist, request and response byte ceilings, and an optional
`AbortSignal`. The Fetch capability is discarded when that invocation ends;
the synchronous `run` method remains default-deny. Request and response
bodies are bounded, response streams are cancelled when the configured byte
limit is exceeded, redirects are rejected by Fetch, and Fetch/CORS failures
map to `HTTPError.BrowserPolicy`. Buffered response text is decoded as strict
UTF-8. JSON query and POST helpers validate their JSON document before
calling Fetch; `QUERY` and the POST convenience methods preserve their
documented media types. Native sockets, listeners, streaming request helpers,
and WebSocket remain unsupported by this browser host path.

Run the JavaScript/WASM boundary checks with
`scripts/test-browser-http-fetch.sh`. The script builds the browser crate for
`wasm32-unknown-unknown`, generates its Node.js bindings with the matching
`wasm-bindgen` CLI, and checks request forwarding, convenience methods,
response decoding, origin denial, body limits, CORS error mapping, and cancellation. This is a Fetch
adapter test under Node.js; it does not claim to verify browser-enforced CORS
against a live remote origin.

## Security and permissions

Applications and packages declare `network.connect` and/or `network.listen` in
`requires`. A declaration is not consent: the runtime checks the concrete
origin or bind endpoint at each operation and prompts for exact user approval
when needed. Package provenance comes from the locked dependency graph;
packages never grant authority. Every redirect, DNS result, reconnect, proxy hop,
TLS server name, and WebSocket destination is validated before its external
effect. URL user information, authorization, cookies, proxy credentials, and
security tokens are redacted from diagnostics. Core header values mark
`Authorization`, `Proxy-Authorization`, `Cookie`, and `Set-Cookie` as sensitive,
so derived request and response debug output does not include their contents.
Other application-defined secret values should use `SecretString` and its
explicit write-only sinks. The HTTP `SecretString` header sink also marks the
chosen field sensitive even when its name is application-defined, such as
`X-Api-Key`.

The HTTP/1.1 parser rejects ambiguous framing, conflicting content lengths,
invalid transfer coding, obsolete folding, invalid whitespace, and forbidden
field bytes. HTTP/2 validates pseudo-fields, lowercase names, field order, and
connection-specific field exclusions. A raw-frame runtime test confirms that
duplicate `:method`, a recognized pseudo-field after a regular field, and an
unknown pseudo-field are rejected before application dispatch on macOS and
Linux ARM64. Broader HTTP/2 conformance remains pending. A malformed message is rejected and the
connection is closed or reset when reuse could permit request smuggling.

The native server enforces fixed runtime bounds for request lines and URLs,
form data, uploads, routes, and active protocol streams. `HTTPServerOptions`
adjusts the connection, request, concurrency and drain limits of the controlled
serving methods. Finite serving methods take the number of accepted requests or
streams in their `max_requests` arguments.

### Kept connections

`serve_forever`, `serve_tls_forever`, `serve_until_shutdown` and
`serve_tls_until_shutdown` answer the requests of an HTTP/1.1 connection one
after another, in the order they arrive. The handler needs no change. Every
request passes the same checks and limits as the first one.

An HTTP/2 connection to these methods carries up to 100 requests at the same
time, each with its own handler, so a browser that loads a page or a proxy that
shares one connection among its users needs only one. `max_handler_tasks` bounds
the handlers that run at once, and the other requests wait for their turn. With
TLS, `HTTPServer.bind_tls` lets the client choose HTTP/2. Without it, the client
has to begin with HTTP/2 by itself, which is called prior knowledge: it is how
Google Cloud Run sends requests to a container that asks for HTTP/2. The
`Upgrade: h2c` header of HTTP/1.1 is ignored.

The bodies over 256 KiB of one HTTP/2 connection hold at most 32 MiB together,
until their handlers end. The next ones wait for room, and past 14 waiting, the
server refuses the request with `REFUSED_STREAM`, which tells the client that it
may send it again. A body that does not say its length counts as the largest one
allowed while it arrives.

An HTTP/1.1 connection closes after a response when:

- the client asked for it with `Connection: close`, or uses HTTP/1.0 without
  asking to keep it;
- the request was refused, or its handler ran past its time;
- the request had a `Transfer-Encoding` or `Upgrade` field, or line endings
  other than CRLF. Only a request whose length was declared leaves no doubt
  about where the next one starts;
- it has carried 1000 requests;
- `max_requests` has no requests left for it. Requests are counted, not
  connections, and a peer that leaves an admitted request unused gives it back.

Over HTTP/2, a refused request, a handler that ran past its time or a cancelled
request ends only its own stream. The connection stops taking requests after
1000, when `max_requests` has none left and at a shutdown, and closes once the
ones in flight are answered.

An idle connection closes when no other request begins within the idle time
(`idle_timeout_ms`, 75 seconds by default), which is longer than the 60 seconds
that load balancers usually keep theirs. Once a request begins, its headers have
the header time (`header_timeout_ms`, 10 seconds by default), and so does the
first request of a connection. A shutdown
closes idle connections at once. While `max_connections` connections are open, a
connection that has been quiet for 50 milliseconds gives up its place, and a
busy one does so after 64 requests, so kept connections do not lock other
clients out.

On Linux, a server holds no more connections than fit in the memory of its
container or machine: about 1800 with 128 MB, 4000 with 256 MB, and 8000 with
512 MB. The next clients wait to be accepted.

### Server limits

`HTTPServerLimits` bounds the headers, body, multipart parts, and handler time
of each request. It is immutable, and every serving method of `HTTPServer`,
`HTTPServerControl` and `HTTPRouter` accepts it as its last parameter,
`limits`. A call without it uses `HTTPServerLimits.defaults()`.

```zirk
import { HTTPServerLimits } from std.http;
import { println } from std.io::stdout;

fn main(): Void {
    match HTTPServerLimits.create(max_body_bytes: 65536, handler_timeout_ms: 5000) {
        Ok(limits) => println(limits.max_body_bytes());
        Error(error) => println(error.to_string());
    }
}
```

| Parameter of `create` | Default | Accepted values |
|---|---|---|
| `max_header_bytes` | 65536 | 1 to 65536 |
| `max_header_count` | 256 | 1 to 256 |
| `max_body_bytes` | 16777216 (16 MiB) | 0 to 16777216 |
| `max_multipart_parts` | 256 | 1 to 256 |
| `handler_timeout_ms` | 30000 (30 s) | 1 to 3600000 (1 h) |
| `max_body_memory_bytes` | 268435456 (256 MiB), or an eighth of the memory of the container when that is less | 1048576 to 1099511627776 (1 TiB) |

A value outside its range gives `HTTPError.InvalidArgument` from `create`, so
it is reported before anything listens.

**The size limits can only be lowered.** Each maximum equals the default. The
server holds a request's headers and body in memory, for each of the
connections it has open at once, so these bounds are what keeps the memory of
one connection, and of the process, bounded whatever values a program chooses.
Handler time does not change the memory of a connection, so it can be raised,
up to one hour, after which a stuck handler still frees its place.

**All the bodies together have a limit too**, `max_body_memory_bytes`. A body of
up to 64 KiB is always received. A larger one first takes room for its
`Content-Length`, or for `max_body_bytes` when the length is unknown or the body
is compressed, and keeps what it uses until the request is answered. When there
is no room, the request waits in order of arrival without being read, so its
client stops sending. After 30 seconds it receives `503` with `Retry-After`. The
limit is at least `max_body_bytes`, whatever value is given. HTTP/3 has a fixed
limit of its own, 128 MiB.

- Header bytes are the sum of the lengths of the field names and values.
  HTTP/2 and HTTP/3 pseudo-fields do not count. A request over either header
  limit receives `431`. HTTP/2 also keeps the protocol stack's own bound on
  the header list, 16 KiB by default.
- The body limit applies to the body as received and to the decoded body. A
  request over it, compressed or not, receives `413` and the handler does not
  run. When `Content-Length` already says so, the answer waits only while the
  body keeps arriving. A router with `on_rejection` writes that answer itself;
  see [Refused bodies](#refused-bodies).
- A `multipart/form-data` request with more parts than a lowered limit
  receives `413` before the handler runs. With the default of 256, the
  handler's own multipart parsing reports `TooManyFields`.
- A refused request ends its HTTP/1.1 connection, so nothing left on it is read
  as another request. In HTTP/2 and HTTP/3 only its stream ends.
- A handler that runs past its time is cancelled and the client receives
  `503`. Cancellation is cooperative: a handler that does not reach a
  cancellation point runs to its end, although the client already has the
  `503`. The handler's time does not cut a response that has already started.
  The task that called the serving method is not cancelled. `serve_once`,
  `serve_next`, `serve_tls_once` and a `serve_tls_many` of one request then
  return `HTTPError.Timeout`; a method that serves several requests carries
  on.
- A WebSocket method applies only the header limits, to the upgrade request. A
  session has no handler time limit, and `max_body_bytes`,
  `max_multipart_parts` and `handler_timeout_ms` do not apply to it.

#### Refused bodies

When a router has `on_rejection`, the server gives it the requests whose body is
over `max_body_bytes`, has more parts than `max_multipart_parts`, or has a
`Content-Encoding` other than `gzip`, `br`, `deflate` and `identity`. The
middleware of the router runs, and so do the steps of `add_step`. Then the
function of `on_rejection` answers, in place of the handler. Its `HTTPRejection`
has the status 413, or 415 for the encoding, the source `Body` and no name, and `request.route()` is the
route that the client asked for. A path without a route still gets `404`.

The body of such a request is not kept: `request.body()` is empty, and
`request.body_refused()` is true. A middleware that reads the body, for example
to check its signature, looks at `body_refused()` first.

Without `on_rejection`, the server answers `413` or `415` with a short text, and no code
of the program sees the request. The same is true for what a router does not
serve, and for a request with too many headers.

No wait that depends on the peer is left open, with or without
`HTTPServerLimits`:

- A WebSocket peer has 10 seconds to send its upgrade request and to complete
  the upgrade. In a session, receiving and sending each give it 30 seconds. A
  `Ping` is a message: it satisfies a `receive` and counts towards the
  session's `max_messages`.
  After a refusal or the end of the session, the connection is closed within 5
  seconds.
- An HTTP/2 connection that serves several requests has 10 seconds to send the
  headers of the first one. It is then closed after 30 seconds with no request
  in flight, or after the header time in the methods that keep connections. A
  request is in flight until its response has been written;
  `PING`, `SETTINGS` and other control frames do not count. The peer has 60
  seconds to take each piece of a response, of at most 16 KiB, so a large body
  can be downloaded slowly but steadily. When a piece is left untaken, the
  connection admits no more requests, gives the other responses up to 60
  seconds to finish, and closes.
- Over HTTP/3, a connection with no request in flight is closed after 30
  seconds. Each 16 KiB piece of a response has 60 seconds, and a stream that
  is not read is reset alone.
- A streaming body is given up, and its producer's task cancelled, when the
  peer takes no queued chunk for 60 seconds, keep-alive comments included,
  whether or not the producer has more to send.

## Errors and cancellation

The current bundled API returns the closed `HTTPError` enum for URL,
permission, transport/protocol, body, timeout, cancellation, redirect, and
method failures. `HTTPHeaderError`, `HTTPRouteError`, and
`HTTPStreamProducerError` describe header validation, route registration, and
stream-producer outcomes. HTTP status codes remain ordinary responses rather than transport failures.

`HTTPClientOptions` currently configures bounded connect,
response-header, and response-idle timeouts, independently from the bounded
origin pool. Cancellation stops pending DNS/connect work, resets or closes the
affected protocol stream, releases pool capacity, removes temporary resources,
and never leaves detached handlers.

These client timeout settings are not server limits. The server's limits are
configured with `HTTPServerLimits` and, for the controlled serving methods,
`HTTPServerOptions`.

## Standards baseline

The normative behavior follows [HTTP Semantics](https://www.rfc-editor.org/rfc/rfc9110.html)
and [Caching](https://www.rfc-editor.org/rfc/rfc9111.html),
[HTTP/1.1](https://www.rfc-editor.org/rfc/rfc9112.html),
[HTTP/2](https://www.rfc-editor.org/rfc/rfc9113.html), the
[HTTP QUERY method](https://www.rfc-editor.org/rfc/rfc10008.html), current
cookie rules, the [WebSocket protocol](https://www.rfc-editor.org/rfc/rfc6455.html)
and its HTTP/2 extension, and the
[WHATWG SSE event-stream format](https://html.spec.whatwg.org/multipage/server-sent-events.html).
Where a platform API disagrees, Zirk preserves this public contract or reports
the feature as unsupported.

---

**Previous:** [← std.net](11-std-net.md) · **Next:** [std.json →](13-std-json.md)
