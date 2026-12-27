## ADDED Requirements

### Requirement: URL components are readable and constructible

`URL` SHALL expose scheme, host, effective and explicit port, path, path segments, query, query parameters, fragment, and origin. It SHALL provide a validated builder and `with_*` replacements that return new values. Percent-encoding SHALL be applied once per component, existing significant escapes SHALL be preserved, and credentials SHALL be rejected. Building and rendering SHALL round-trip.

#### Scenario: Reserved characters in a segment
- **WHEN** a segment `a/b c` is added to a path
- **THEN** it renders as `a%2Fb%20c` and reads back as one segment

#### Scenario: Replace the query
- **WHEN** `with_query` is called on a URL
- **THEN** a new URL has the query and the original is unchanged

### Requirement: Query and path parameters are accessible by name

Requests SHALL expose decoded query parameters with first-value, all-values, and presence queries that preserve order and repetition, and SHALL report malformed encoding as a typed error. Handlers SHALL read path parameters by the name in the route pattern. Typed reads SHALL distinguish absence from an unparseable value. Parameter count and size SHALL be bounded.

#### Scenario: Repeated parameter
- **WHEN** a request has `?tag=a&tag=b&empty=`
- **THEN** all values of `tag` are `a, b` and `empty` is present with an empty value

#### Scenario: Named path parameter
- **WHEN** a route `/users/:id` receives `/users/42`
- **THEN** the handler reads `id` as `42`, and as an integer through the typed read

### Requirement: Cookies are values with caller-owned storage

`Cookie` SHALL represent name, value, domain, path, expiry, secure, HTTP-only, and same-site attributes with validation. Servers SHALL read request cookies and set response cookies through it. `CookieJar` SHALL accept cookies supplied by the caller, attach to a client, list metadata, remove entries, and export and import a versioned bounded document. The library SHALL NOT write storage itself. Session cookies SHALL be left out of an export unless requested, expired cookies SHALL NOT be restored, and imported cookies SHALL pass the same validation as received ones. Rendering SHALL redact values.

#### Scenario: Persist and restore
- **WHEN** a jar is exported, written by the caller, and imported in another run
- **THEN** matching requests send the persistent cookies and no session cookie

#### Scenario: Tampered document
- **WHEN** an imported document has an invalid cookie or unknown version
- **THEN** import returns a typed error and the jar is unchanged

#### Scenario: Cookie for another site
- **WHEN** a caller-supplied cookie for one domain is attached and a request goes to another
- **THEN** the cookie is not sent

### Requirement: HTTP clients can present a TLS identity

A client SHALL accept a certificate chain and private key together with the exact HTTPS origins that may receive them. The identity SHALL be presented only to those origins, including after redirects and through proxies, in HTTP/1.1, HTTP/2, and HTTP/3. An invalid chain, key, or mismatch SHALL be a typed error at client creation. The key SHALL never be rendered. Pooled connections SHALL NOT be shared between clients with different identities.

#### Scenario: Server requires a client certificate
- **WHEN** a listed origin requests a certificate
- **THEN** the handshake succeeds and the server sees the identity

#### Scenario: Redirect to another origin
- **WHEN** a listed origin redirects to an unlisted one that requests a certificate
- **THEN** no identity is presented

### Requirement: TLS identity applies to WebSocket

A WebSocket client SHALL accept the same origin-bound TLS identity as HTTP clients, over HTTP/1.1 and HTTP/2, under the same rules.

#### Scenario: WebSocket server requires a certificate
- **WHEN** a listed `wss` origin requests a client certificate
- **THEN** the connection opens with the configured identity

### Requirement: Stacked content codings share one budget

Clients and servers SHALL decode a bounded number of supported stacked content codings in reverse order of application. The encoded size, decoded size, expansion ratio, and processing budget SHALL apply to the whole stack. An unsupported coding anywhere in the stack SHALL be a typed error before the body is exposed.

#### Scenario: Two codings
- **WHEN** a response declares `Content-Encoding: gzip, br` within the limits
- **THEN** the body is decoded as `br` and then as `gzip`

#### Scenario: Each layer is small but the total is not
- **WHEN** no single layer exceeds the expansion limit but the whole stack does
- **THEN** decoding stops with a typed limit error

### Requirement: Responses expose their final URL and redirect hops

A response SHALL expose its final URL and a bounded list of hop values with status, method, and destination. Rendered and serialized forms SHALL redact user information and query values and SHALL omit fragments.

#### Scenario: Request with two redirects
- **WHEN** a request follows two redirects
- **THEN** the response reports two hops in order and the final URL

### Requirement: Retry policy is configurable within safe bounds

A client SHALL accept a retry policy with attempt count, initial and maximum delay, and the statuses that may be retried. Only replayable requests with safe methods SHALL be retried. `Retry-After` SHALL be honored up to the configured maximum. The wait SHALL be cancellable. Without a policy, statuses SHALL NOT be retried.

#### Scenario: Temporary unavailability
- **WHEN** a GET with a policy for status 503 receives 503 with `Retry-After: 1` and then 200
- **THEN** the caller receives the 200 response after at least one second

#### Scenario: Unsafe method
- **WHEN** a retry policy is applied to a POST request
- **THEN** a typed error is returned before the request is sent

### Requirement: Server limits are configurable

Every serving method SHALL accept validated limits for header size and count, body size, multipart parts, and handler time. Defaults SHALL equal the current fixed limits, and values above documented maximums SHALL be a typed error before the server listens. A request over a limit SHALL receive the matching 4xx status, and an expired handler SHALL be cancelled cooperatively.

#### Scenario: Smaller body limit
- **WHEN** a server limits bodies to 1 KiB and receives 2 KiB
- **THEN** it responds with 413 and the handler does not receive the full body

### Requirement: Responses decode typed JSON through an instance method

`HTTPResponse.json<T>()` SHALL consume the body once and return the same results and errors as `decode_json<T>(response)`.

#### Scenario: Typed body
- **WHEN** a JSON response is read with `response.json<User>()`
- **THEN** it returns the decoded value, and a second read returns `HTTPError.BodyConsumed`
