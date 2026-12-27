## ADDED Requirements

### Requirement: DNS returns typed records

`DNS` SHALL provide typed `A`, `AAAA`, `CNAME`, `MX`, `TXT`, and `SRV` queries and reverse lookup of an `IPAddress`. Queries SHALL use the system's configured resolvers, SHALL be authorized for the exact queried name, and SHALL bound answers, record sizes, alias depth, time, and cache entries. Absence of records SHALL be distinct from a nonexistent name and from failure. A returned name or address SHALL NOT grant authority to connect.

#### Scenario: Mail records
- **WHEN** an approved name has two MX records
- **THEN** they are returned with preference and host name, ordered by preference

#### Scenario: Text record with several strings
- **WHEN** a TXT record contains several strings or bytes that are not text
- **THEN** the strings are preserved as bytes with a fallible text form

#### Scenario: Name without consent
- **WHEN** a query is made for a name that is not approved
- **THEN** it returns a permission error and no query is sent

### Requirement: Address components are typed values

`IPv4Address`, `IPv6Address`, `HostName`, `Port`, `NetworkPrefix`, and `ScopedIPv6Address` SHALL be immutable values with fallible parsing, canonical text, and equality. `HostName` SHALL normalize with IDNA2008. `Port` SHALL accept 0 through 65535, and connecting operations SHALL reject port 0. `NetworkPrefix` SHALL test containment and SHALL NOT match across address families. `IPAddress` SHALL report its family and special-purpose classification.

#### Scenario: Prefix containment
- **WHEN** `NetworkPrefix.parse("10.0.0.0/8")` tests `10.2.3.4` and `11.0.0.1`
- **THEN** the results are true and false

#### Scenario: Prefix with host bits
- **WHEN** a prefix has bits set beyond its length
- **THEN** parsing returns a typed error

#### Scenario: Link-local connection
- **WHEN** a program connects to `fe80::1` with an approved interface scope
- **THEN** the connection uses that interface only

### Requirement: Socket options and timeouts are configurable within bounds

TCP, TLS, UDP, and local connections SHALL accept typed options for the connect, read, write, and handshake timeouts that apply to them. TCP SHALL also accept no-delay and keepalive settings, listeners SHALL accept a backlog and address reuse, and sockets SHALL accept buffer sizes. A timeout SHALL be a positive `Duration` up to a documented maximum, and invalid options SHALL return a typed error before any network effect. Defaults SHALL stay as they are. A read timeout SHALL leave the stream usable; a timed-out `write_all` SHALL report how many bytes were accepted.

#### Scenario: Read timeout
- **WHEN** no data arrives within a configured 100 millisecond read timeout
- **THEN** the read returns a timeout error and a later read can return data

#### Scenario: Invalid option
- **WHEN** a negative timeout is configured
- **THEN** a typed error is returned and no socket is opened

## MODIFIED Requirements

### Requirement: DNS and connect authorization are checked at the effect boundary

An outbound connection SHALL require effective `network.connect.origins` authority. The runtime SHALL validate the requested origin, DNS answer, and every candidate address immediately before each connect attempt. DNS caches SHALL be bounded and SHALL NOT grant authority.

The connect boundary SHALL reject IPv6 socket candidates with a nonzero
interface scope ID unless the caller connects to a `ScopedIPv6Address` and
consent names that address together with its interface.
The `IPAddress` and host-port parsers SHALL reject IPv6 zone identifiers;
only `ScopedIPv6Address` expresses an interface scope.

#### Scenario: DNS changes to a forbidden address
- **WHEN** an authorized hostname resolves to or is rebound to an address outside the effective grant
- **THEN** the runtime denies the connection before opening the socket
- **AND** it returns a typed network permission error without exposing unrelated host state

#### Scenario: A candidate selects an ungranted IPv6 interface
- **WHEN** a connection candidate contains a nonzero IPv6 scope ID that consent does not name
- **THEN** the runtime rejects it before creating a socket
- **AND** an exact origin grant does not implicitly authorize interface-specific routing

#### Scenario: A public endpoint includes an IPv6 zone identifier
- **WHEN** a caller parses an IPv6 literal or host-port endpoint with a zone suffix
- **THEN** parsing returns the typed invalid-address error before DNS or network access
