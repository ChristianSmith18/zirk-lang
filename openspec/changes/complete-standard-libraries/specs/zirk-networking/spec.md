## ADDED Requirements

### Requirement: DNS returns typed records

`DNS` SHALL provide typed `A`, `AAAA`, `CNAME`, `MX`, `TXT`, and `SRV` queries and reverse lookup of an `IPAddress`. Queries SHALL use the system's configured resolvers unless the caller supplies another, SHALL be authorized for the exact queried name, and SHALL bound answers, record sizes, alias depth, time, and cache entries. Absence of records SHALL be distinct from a nonexistent name and from failure. A returned name or address SHALL NOT grant authority to connect.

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

### Requirement: Encrypted DNS resolvers are explicit

`DNSResolver` SHALL offer the system resolver, DNS over TLS, and DNS over HTTPS. DNS queries, host-name connections, and HTTP clients SHALL accept a resolver and SHALL default to the system one. An encrypted resolver SHALL be configured with the server's IP address and certificate name, and its certificate SHALL be validated. The server's origin SHALL require connect authority separately from the queried name. A failure of an encrypted resolver SHALL be a typed error, and the runtime SHALL NOT retry the query without encryption or through another resolver.

#### Scenario: Query over TLS
- **WHEN** a program queries an approved name through an approved DNS over TLS server
- **THEN** it receives the typed records and no unencrypted query is sent

#### Scenario: Server certificate does not match
- **WHEN** the resolver's certificate does not match its configured name
- **THEN** the query returns a typed error and no other resolver is contacted

#### Scenario: Resolver without consent
- **WHEN** the queried name is approved but the resolver's origin is not
- **THEN** the query returns a permission error before any connection

### Requirement: DNSSEC validation is performed locally

A resolver SHALL accept a DNSSEC policy of off, report, or require, with off as the default. With validation on, the runtime SHALL verify signatures from a bundled root trust anchor and SHALL classify each answer, including absence, as secure, insecure, bogus, or indeterminate. A bogus answer SHALL be a typed error that does not expose its records. The require policy SHALL reject every answer that is not secure. A resolver's own claim that an answer was validated SHALL NOT change the classification.

#### Scenario: Valid chain
- **WHEN** a signed name is queried with the report policy
- **THEN** the records are returned with the secure classification

#### Scenario: Tampered record
- **WHEN** a record in a signed zone does not match its signature
- **THEN** the query returns the bogus error under both the report and the require policy

#### Scenario: Unsigned zone
- **WHEN** a name in an unsigned zone is queried
- **THEN** report returns the records as insecure and require returns a typed error

### Requirement: The DNS cache follows record lifetimes and grants nothing

A resolver MAY cache answers for their TTL and absence for the zone's negative TTL, within documented limits of time, entries, and bytes. Cached answers SHALL keep their DNSSEC classification and SHALL NOT be shared between different policies or resolvers. Name authority SHALL be checked before a cached answer is returned.

#### Scenario: Expired entry
- **WHEN** a cached record's lifetime has passed
- **THEN** the next query contacts the resolver

#### Scenario: Cached name without consent
- **WHEN** a requester without consent queries a name that is cached
- **THEN** it receives a permission error

### Requirement: Host-name connections attempt addresses concurrently

A connection to a host name SHALL interleave address families and start further attempts after a bounded delay or a failure, as RFC 8305 describes, with a bounded number of attempts. Each address SHALL be authorized immediately before its attempt. The first established connection SHALL win and the others SHALL be closed. When all attempts fail, the error SHALL report the failures.

#### Scenario: First address does not answer
- **WHEN** the IPv6 address of a host does not answer and its IPv4 address does
- **THEN** the connection uses IPv4 without waiting for the IPv6 timeout

#### Scenario: Answer mixes allowed and forbidden addresses
- **WHEN** one of the candidate addresses is outside the effective grant
- **THEN** no connection is attempted to that address

### Requirement: TLS settings form one typed configuration

`TLSConfiguration` SHALL be an immutable validated value that holds protocol bounds, trust roots, optional identity, ALPN protocols, server name, and session resumption, and TLS clients, listeners, and stream upgrades SHALL accept it. The configured server name SHALL be sent and verified. Resumption SHALL be off by default, in memory, and bounded, SHALL NOT cross identities, trust settings, or server names, and SHALL NOT send early data.

#### Scenario: Resumed session
- **WHEN** two connections use one configuration with resumption enabled against a server that supports it
- **THEN** the second reports a resumed session with the same verified peer

#### Scenario: Another identity
- **WHEN** a second configuration differs only in its client identity
- **THEN** it does not resume the first configuration's session

### Requirement: Broadcast and multicast are explicit

A UDP socket SHALL send broadcast datagrams and join multicast groups only after explicit options and with authority for the exact destination or group and interface. Multicast reach SHALL default to the local network. A datagram larger than the receive limit SHALL return a typed error with the required size when the platform reports it, and SHALL never be truncated silently.

#### Scenario: Broadcast not enabled
- **WHEN** a socket without the broadcast option sends to a broadcast address
- **THEN** it returns a typed error and sends nothing

#### Scenario: Leave a group
- **WHEN** a socket that joined a group is closed
- **THEN** its membership ends

### Requirement: The network package has a namespace form and platform causes

`Net.*`, including `Net.TLS.*`, SHALL expose the same symbols as the direct imports. Network errors SHALL expose an optional platform cause with a stable category and the operating-system code, without addresses, names, or credentials that the error does not already expose.

#### Scenario: Both import forms
- **WHEN** a value created through `Net.IPAddress` is passed where the directly imported `IPAddress` is expected
- **THEN** the program compiles, because both name one type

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
