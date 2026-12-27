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
