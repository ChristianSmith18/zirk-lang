# `std.net`

`std.net` is Zirk's transport-level networking module. Its target contract
covers immutable address values, DNS resolution, TCP streams and listeners,
UDP sockets, local sockets, network-interface inspection, and authenticated
TLS connections. The current native preview exposes address values, bounded
DNS resolution, TCP streams and listeners, UDP datagrams, local streams and
listeners, permission-gated interface snapshots, and authenticated TLS
connections.
HTTP is a separate protocol layer documented in
[`std.http`](12-std-http.md).

The optional native HTTP/3 feature and public client/server entry points are
implemented. Target-specific test evidence is tracked in the
[feature-status catalog](../../init/ZIRK_FEATURE_STATUS.md); older CI run
numbers and results below are historical snapshots, not a claim that the
current revision has a green full target matrix.

The module follows the standard-library I/O contract: operations return typed
`Result` values, waiting suspends the current task rather than occupying a
scheduler thread, cancellation closes or restores owned resources, buffers are
bounded, and every external effect is checked against the effective project
permissions.

> **Implementation status:** this chapter documents the public API currently
> available in the native preview. Target-level evidence and known CI
> limitations are tracked in the [feature-status
> catalog](../../init/ZIRK_FEATURE_STATUS.md). Unsupported operations must
> preserve the documented permissions, cancellation, and resource limits.
>
> The current native preview exposes `std.net::tcp.TCPStream` and
> `std.net::tcp.TCPListener`, both with managed
> `Resource<TCPResourceError>` scope cleanup. Streams support exact
> `tcp://host:port` connect grants, bounded read/write operations, and
> `TCPStream.peer_address()` for the numeric remote endpoint. Listeners
> support numeric-IP bind under a separate exact `network.listen` consent
> and accept connections into streams owned by the accepting task. These `Resource<E>` handles are task-owned and cannot be captured across a `Thread.run` boundary; the checker rejects TCP and TLS resource captures with `E0482`, while runtime operations independently enforce the owner task. String
> endpoint entry points remain available. `std.net::address.IPAddress` parses
> canonical IPv4/IPv6 literals without DNS or scoped IPv6 zones, and
> `SocketAddress.parse(ip, port)` combines one such validated literal with a
> non-zero `UInt16` port. `TCPStream.connect_to` and `TCPListener.bind_to`
> accept that typed address and produce the same canonical permission-scoped
> TCP origin. `HostPortAddress.parse(host, port)` now creates a canonical
> outbound host/port authority, including IDNA normalization and bracketed
> IPv6 formatting, without resolving DNS. `TCPStream.connect_to_host` checks
> existing consent for the canonical origin before resolving the host. The bundled
> `std.net::udp`, `std.net::local`, and `std.net::interfaces` modules expose
> bounded datagrams, local byte streams, and permission-gated interface
> snapshots. The `std.net::dns` module exposes
> `DNS.resolve(origin)`, which requires an exact approved `tcp://`, `http://`,
> or `https://` origin and returns a bounded `List<String>` of validated IP
> literals. Typed records and encrypted resolvers go through `DNSResolver`. The
> `std.net::tls` preview exposes authenticated `TLSStream` client connections
> with system trust roots or explicit DER roots, TLS 1.3 defaults, and opt-in
> TLS 1.2. `TLSListener` exposes a server listener with explicit DER identity
> and the separate listen permission.

The TLS preview accepts an HTTPS origin string and uses the operating system's
trust roots by default. `TLSStream.connect_with_trust_roots(endpoint,
roots_der, allow_tls12)` accepts an explicit non-empty set of DER root
certificates; malformed roots are rejected and the aggregate trust store is
bounded. TLS 1.2 is enabled only when `allow_tls12` is `true`. Both connection
forms validate the certificate chain, host name, and SNI and require matching
operation-local consent for the concrete network resource. Streams expose bounded reads, backpressured writes,
explicit close-notify shutdown, and task-owned resource cleanup. `TLSListener.bind`
accepts a numeric `tcp://` endpoint, an explicit DER certificate chain and
private key, and the TLS 1.2 opt-in. Binding requires consent for its exact address and port under
`network.listen`; accepted TLS streams belong to the accepting
task. `TLSStream.peer_address()` returns the numeric remote address.
`TLSStream.connect_with_options(endpoint, roots_der, allow_tls12, protocols)`
combines ALPN with an explicit trust store and TLS 1.2 opt-in; an empty trust
store uses system roots. `TLSStream.negotiated_alpn()` returns the selected
protocol or `null` when the peer selected none. `TCPStream.upgrade_tls(endpoint,
roots_der, allow_tls12, protocols)` transfers its already-connected socket to
an authenticated `TLSStream`; it does not open another TCP connection. The
caller must hold both saved consent for the `tcp://` destination and the matching
`https://` grant for the TLS origin and peer. Invalid configuration or denied
authority leaves the TCP stream available. Once the TLS handshake begins, the
TCP handle is consumed, and a failed or cancelled handshake closes that socket.
For HTTP servers,
`TLSListener.bind_for_http` advertises `h2` and `http/1.1` through ALPN;
generic `TLSListener.bind` does not advertise an application protocol.

## Imports and naming

The namespace and direct-import forms name the same symbols:

```zirk
import { Net } from std.net;
import { IPAddress } from std.net::address;
import { println } from std.io::stdout;

match Net.IPAddress.parse("127.0.0.1") {
    Ok(address) => show(address); // `show` takes an `IPAddress`.
    Error(error) => println(error);
}
```

`Net.X` reaches every public declaration of the package, and `Net.TLS.X` also
reaches the TLS ones. `Net` can be renamed with `import { Net -> Network }`.
The namespace is resolved per file. A name reached through `Net` does not
collide with a declaration of the same name in the program: `Net.Port` and a
program's own `Port` are different types, and messages call each by its name.

Use `IPv4` and `IPv6` with a lowercase `v`. Other networking acronyms remain
uppercase: `DNS`, `TCP`, `UDP`, and `TLS`.

## Address values

These values are immutable. Every parser is fallible, returns `AddressError`,
and performs no DNS lookup and opens no socket.

| Type | Meaning | Operations |
| --- | --- | --- |
| `IPAddress` | A canonical IPv4 or IPv6 literal. | `parse`, `as_string`, `equals`, `family`, `is_ipv4`, `is_ipv6`, `classification`, `as_ipv4`, `as_ipv6` |
| `IPv4Address`, `IPv6Address` | A literal of one family. | `parse`, `as_string`, `equals`, `classification`, `to_ip` |
| `HostName` | A domain name in its IDNA2008 ASCII form. | `parse`, `as_string`, `to_unicode`, `equals` |
| `Port` | 0 through 65535. | `Port(number)`, `create`, `parse`, `number`, `as_string`, `equals` |
| `NetworkPrefix` | A CIDR network such as `10.0.0.0/8`. | `parse`, `contains`, `address`, `length`, `as_string`, `equals` |
| `ScopedIPv6Address` | A link-local address and its interface, `fe80::1%en0`. | `parse`, `address`, `interface_name`, `as_string`, `equals` |
| `SocketAddress` | An IP literal and a non-zero port. | `parse`, `of`, `ip`, `port`, `as_tcp_origin` |
| `HostPortAddress` | An outbound DNS name or IP literal and a non-zero port. | `parse`, `host`, `port`, `as_tcp_origin` |

`to_ip()` and `NetworkPrefix.address()` return
`Result<IPAddress, AddressError>`; `ScopedIPv6Address.address()` returns the
address text without the zone. `as_ipv4()` and `as_ipv6()` return `null` for
the other family. `host()` returns the normalized name or IP literal without
brackets.

`classification()` returns an `AddressClass`: `Global`, `Private`, `Shared`,
`Loopback`, `LinkLocal`, `Multicast`, `Broadcast`, `Unspecified`,
`Documentation`, `Benchmarking`, or `Reserved`. A class describes an address;
it grants nothing.

`Port` accepts 0, which only asks a listener for any free port. Operations that
connect reject it with `AddressError.InvalidPort`.

`NetworkPrefix.parse` rejects bits set beyond the length with `HostBitsSet`,
and a prefix never contains an address of the other family:

```zirk
match NetworkPrefix.parse("10.0.0.0/8") {
    Ok(network) => match IPAddress.parse("10.2.3.4") {
        Ok(address) => println(network.contains(address)); // true
        Error(error) => println(error);
    };
    Error(error) => println(error);
}
```

`HostName.parse` and `HostPortAddress.parse` normalize domain names with IDNA.
The validation is an approximation of IDNA2008, not the registry's full table:

1. One trailing dot is removed, and input over 1024 bytes is refused.
2. UTS 46 compatibility mapping (case folding, width) and its strict checks
   apply, with STD3 rules and DNS length limits.
3. Every character of the resulting labels must be a lowercase, other, or
   modifier letter, a nonspacing or spacing mark, a decimal digit, the hyphen,
   or one of U+00B7, U+0375, U+05F3, U+05F4, U+06FD, U+06FE, U+0F0B, U+200C,
   U+200D, U+3007, U+30FB.
4. The ASCII form is at most 253 bytes, and its last label is not numeric, so a
   malformed IPv4 literal is never taken for a host name.

The contextual rules of RFC 5892 are those UTS 46 checks; symbols that IDNA2008
allows or forbids one by one are not looked up in its derived property table. `IPAddress` and `HostPortAddress` reject IPv6 zone
identifiers: only `ScopedIPv6Address` expresses an interface.

## DNS

`DNS.resolve(origin)` asks the operating system for the addresses a connection
would use. Typed records, encrypted resolvers, and DNSSEC go through a
`DNSResolver`.

### Records

```zirk
import { DNS } from std.net::dns;
import { println } from std.io::stdout;

fn main(): Void {
    match DNS.query_mx("example.com") {
        Ok(answer) => {
            for entry in answer.records() {
                println(entry.exchange());
            }
        }
        Error(error) => println(error);
    };
}
```

| Query | Answer | Record |
| --- | --- | --- |
| `query_a(name)`, `query_aaaa(name)` | `DNSAddressAnswer` | `IPAddress` |
| `query_cname(name)`, `reverse(address)` | `DNSNameAnswer` | `String` |
| `query_mx(name)` | `DNSMXAnswer` | `MXRecord`: `preference()`, `exchange()` |
| `query_txt(name)` | `DNSTXTAnswer` | `TXTRecord`: `strings()` as bytes, `text()` |
| `query_srv(name)` | `DNSSRVAnswer` | `SRVRecord`: `priority()`, `weight()`, `port()`, `target()` |

Each is a method of a resolver, and a static method of `DNS` that uses the
system resolver. An answer also gives `ttl()`, the seconds it may still be
reused, and `dnssec()`. A name that does not exist is `NameNotFound`; a name
that exists without the asked type gives an empty list. Aliases are followed for
at most 8 steps (`AliasLimit`, also for a loop), and an answer is limited to 32
records and 32 KiB (`AnswerLimit`). A query takes at most 10 seconds, and is
cancelled with its task. Record queries through `DNS.query_*` send DNS messages
to the servers configured on the host; they are not the host's own lookup call,
so sources such as a hosts file are not consulted.

### Encrypted resolvers

`DNSResolver.over_tls(address, server_name)` and
`DNSResolver.over_https(address, server_name, path)` name a server by IP address
and by the name its certificate must cover, so reaching it needs no earlier
lookup. `trusting(root_der)` replaces the platform's trust roots for that
server. A failed query returns an error (`Unreachable`, `Certificate`,
`Protocol`, `Timeout`); it is never retried another way. The messages of one
question, including those DNSSEC validation needs, share one connection; if the
server closes it, the program reconnects to the same server. The platform's
trust roots are read once per process. A connection to a host name asks for its
IPv6 and IPv4 addresses at the same time.

A resolver is a value. It is passed to the code that uses it and changes nothing
elsewhere in the program:

- `resolver.query_*(...)` and `resolver.reverse(address)`;
- `TCPStream.connect_with_resolver(endpoint, resolver, options)` and
  `TLSStream.connect_with_resolver(endpoint, resolver, options)`, where
  resolution failures are reported as `DnsFailure`;
- `HTTPClient.use_resolver(resolver)`, for every request and WebSocket of that
  client that has not started yet, including those waiting for their turn. The
  client's idle connections are dropped, and connections in use are not kept.

Consent is needed twice: `dns://<name>` for a query, or the endpoint's own
origin for a connection, and the server's origin, `tls://<ip>:<port>` or
`https://<ip>:<port>`, under `network.connect`. Addresses a chosen resolver
returns to a connection obey the same address policy as the system's.

### DNSSEC

`resolver.with_dnssec(policy)` validates in the program, from the bundled root
trust anchor. A resolver's own claim of validation is ignored.

| `DNSSECPolicy` | Effect |
| --- | --- |
| `Off` (default) | No validation; `dnssec()` is `Unchecked`. |
| `Report` | `dnssec()` is `Secure`, `Insecure`, or `Indeterminate`; a `Bogus` answer is an error. |
| `Require` | Only `Secure` answers are returned; `Insecure` and `Indeterminate` are `NotSecure`. |

`Insecure` means the chain proves that the zone is not signed; `Indeterminate`
means no conclusion could be reached. Chain depth, signatures per record set,
and NSEC3 iterations are bounded.

### Cache

Each resolver value keeps its own answers, separate by policy, for their TTL and
at most one hour; absence is kept for the zone's negative lifetime and at most
five minutes. The cache holds at most 256 entries and 1 MiB. Consent is checked
before the cache is read, so revoking it stops a cached name too.

### Addresses for connections

```zirk
match DNS.resolve("https://example.com:443") {
    Ok(addresses) => {
        for address in addresses {
            println(address);
        }
    }
    Error(error) => stderr.println(error);
}
```

Resolution is task-aware and cancellation-safe. Positive and negative answers
may be cached according to their TTL, but both caches are bounded. A cached
answer does not bypass permissions: every resolved address is checked again
immediately before every connect attempt. Hostname answers must be globally
routable, except as the end of this section shows. Special-purpose prefixes follow IANA's global-reachability
assignments, including globally reachable exceptions inside otherwise
restricted protocol-assignment blocks. IPv4/IPv6 documentation ranges,
benchmarking, private, shared, and local addresses are rejected. Translation
and transition prefixes remain blocked even when a registry permits forwarding,
because they can route a hostname destination into another address family or
scope. This prevents a permitted host name from using DNS rebinding to reach a
forbidden local or private address. The addresses where a cloud machine gives its
credentials, such as `169.254.169.254`, are closed in every form, also when one
is written as the origin. A
fresh answer set is added to the cache only after every candidate passes the
origin and address policy checks; a mixed public/private set is rejected and
never retained. A runtime loopback regression seeds a cached host name with a
private listener address and confirms the transport rejects it before the
listener receives a connection; it passes on macOS ARM64, Linux ARM64, and
Linux x86_64 Docker emulation. Connect candidates with a nonzero IPv6 interface
scope ID are rejected because remote-origin consent does not identify a local
network interface. IPv4-mapped IPv6 answers follow the policy for their
embedded IPv4 address, so mapped private and documentation addresses remain
blocked.

A name of a private network, such as the one of a database in a cloud or of
another container, is named with `private` before its origin:

```text
requires {
    network.connect: "private tcp://db:5432";
}
```

```text
    network.connect: tcp://db:5432, also in a private network or in this computer
```

With that approval the name may lead to a private address (`10.0.0.0/8`,
`172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`) or to this
computer, and also to a public one. It is only for that protocol, name and port.
Every other address that is not public stays refused, and so do the credentials
of a cloud. Without `private`, a name that leads there is refused, and a warning
says what to write. An origin with an address, such as `tcp://10.0.0.5:5432`,
does not need it: the question already shows where it leads.

`DNS.resolve(origin: String): Result<List<String>, DNSError>` requires an
origin that exactly matches an approved network connect scope before the host
resolver runs. The runtime bounds the answer set and rejects forbidden
hostname addresses before returning any result. A later connect independently
rechecks saved consent and each resolved address. Timeouts, resolver
failures, denied origins, and disallowed address sets remain typed errors.

## TCP clients

`TCPStream.connect` accepts a canonical `tcp://host:port` origin.
`TCPStream.connect_to` accepts a validated IP `SocketAddress`, while
`TCPStream.connect_to_host` accepts a `HostPortAddress`. Each form suspends the
current cooperative task while connecting; host-name connections check the
exact origin consent before DNS and validate every resolved address.

```zirk
import { HostPortAddress } from std.net::address;
import { TCPStream } from std.net::tcp;
import { stderr } from std.io;
import { println } from std.io::stdout;

fn main(): Void {
    match HostPortAddress.parse("example.com", 443) {
        Ok(address) => match TCPStream.connect_to_host(address) {
            Ok(stream) => {
                mut request_bytes: Array<Byte> = [71, 69, 84];
                match stream.write_all(request_bytes) {
                    Ok(_) => println("request sent");
                    Error(error) => stderr.println(error);
                }
                _ = stream.close();
                println("stream closed");
            }
            Error(error) => stderr.println(error);
        };
        Error(error) => stderr.println(error);
    }
}
```

### Several addresses

When a name resolves to several addresses, the connection alternates address
families and starts another attempt 250 milliseconds after the previous one,
or at once when it fails, with at most eight attempts. Every address is checked
against consent immediately before its own attempt, and an address that is not
allowed is never contacted. The first established connection wins and the
others are closed. When all of them fail, `NetworkCause.attempts()` lists the
category of each failure.

### Scoped IPv6

`TCPStream.connect_scoped(address, port)` connects to a link-local address
through the interface it names, and through no other. Consent names both, as
`tcp://[fe80::1%en0]:8080`. Consent without the interface does not cover a
scoped address, and a string endpoint with a zone is rejected. Scoped
connections are available for TCP.

A `TCPStream` is an ordered byte stream:

- `read(max_bytes)` returns `TCPReadResult<Array<Byte>>` with `Value`, `End`,
  or `Error`;
- `write(bytes)` may succeed after writing only part of the input and reports
  the written byte count;
- `write_all(bytes)` applies backpressure and completes only after all bytes
  have been accepted or a typed error occurs;
- `peer_address()` returns the numeric remote socket address as a string;
- `shutdown()` performs an explicit write-side shutdown;
- `close()` is idempotent; task-owned resource cleanup also closes an
  abandoned stream when its owning task exits.

## Options and timeouts

`std.net::options` holds validated, immutable option values. Each `create` call
takes named arguments that default to "unchanged" and returns
`NetworkOptionError` before any socket exists.

| Value | Arguments | Applied by |
| --- | --- | --- |
| `TCPOptions` | `connect_timeout`, `read_timeout`, `write_timeout`, `no_delay`, `keepalive`, `send_buffer`, `receive_buffer` | `TCPStream.connect_with_options`, `configure` |
| `TCPListenerOptions` | `backlog`, `reuse_address`, `send_buffer`, `receive_buffer` | `TCPListener.bind_with_options` |
| `TLSOptions` | `connect_timeout`, `handshake_timeout`, `read_timeout`, `write_timeout` | `TLSStream.connect_with_socket_options`, `configure` |
| `UDPOptions` | `read_timeout`, `write_timeout`, `send_buffer`, `receive_buffer`, `broadcast`, `multicast_hops` | `UDPSocket.connect_with_options`, `bind_with_options`, `configure` |
| `LocalOptions` | `connect_timeout`, `read_timeout`, `write_timeout` | `LocalStream.connect_with_options`, `configure` |

| Setting | Bounds | Error |
| --- | --- | --- |
| Timeouts | More than zero, at most 24 hours. | `InvalidTimeout` |
| `keepalive` | At least one second, at most 24 hours. It is the idle time and the probe interval. | `InvalidKeepalive` |
| Buffers | 1 byte to 16 MiB; the host may round them. | `InvalidBufferSize` |
| `backlog` | 1 to 65535; the host may lower it. Without it, 4096 in Linux and macOS, and 1024 in Windows. | `InvalidBacklog` |
| `multicast_hops` | 1 to 255; 1, the local network, by default. | `InvalidHopLimit` |

```zirk
match TCPOptions.create(connect_timeout: 5s, read_timeout: 100ms) {
    Ok(options) => match TCPStream.connect_with_options("tcp://127.0.0.1:8080", options) {
        Ok(stream) => match stream.read(64 as UInt64) {
            TCPReadResult.Value(bytes) => println(bytes.length);
            TCPReadResult.End => println("closed");
            TCPReadResult.Error(error) => println(error); // Timeout
        };
        Error(error) => println(error);
    };
    Error(error) => println(error);
}
```

Without options the defaults stay: a 30-second connect and handshake timeout,
no read or write timeout, and the host's socket settings. A read timeout leaves
the stream usable. After a `write_all` returns `Timeout`, `accepted_bytes()`
gives the number of bytes already handed to the operating system. Each read or write buffer is capped at 1 MiB.

## TCP servers

`TCPListener.bind` validates the listen address and permission before opening a
socket. `accept` suspends its task and returns a stream owned by the accepting
task. The accepted `TCPStream.peer_address()` reports the connecting peer's
numeric address; outbound streams report the remote endpoint they connected to.

```zirk
import { TCPListener } from std.net::tcp;
import { stderr } from std.io;
import { println } from std.io::stdout;

fn main(): Void {
    match TCPListener.bind("tcp://0.0.0.0:8080") {
        Ok(listener) => {
            match listener.accept() {
                Ok(stream) => {
                    println("accepted connection");
                    _ = stream.close();
                }
                Error(error) => stderr.println(error);
            }
            _ = listener.close();
        }
        Error(error) => stderr.println(error);
    }
}
```

Canceling `accept` removes only that waiter unless its owning scope also closes
the listener. `std.net` exposes one accept operation on the caller's task; it
does not create an application-level accept queue or spawn handlers. The
pending-connection backlog is set with `TCPListenerOptions`. HTTP server request limits and HTTP/2 stream
concurrency are protocol-level policies documented in `std.http`. The runtime
uses its reactor; it does not create one thread per listener or connection.

## UDP datagrams

`UDPSocket.connect(endpoint)` creates a task-owned socket scoped to one
approved peer. `UDPSocket.bind(endpoint)` creates a receiver under the separate
UDP listen permission. `receive(max_bytes)` returns one complete `UDPDatagram`
with its canonical numeric peer address; oversized datagrams fail instead of
being silently truncated.

UDP preserves message boundaries. `receive`, also spelled `receive_from`,
returns the payload and source address together. A datagram larger than
`max_bytes` returns `UDPError.BufferLimitExceeded` and is never cut short;
`required_size()` then gives its size.

An unconnected socket can reply only to destinations that the application
approved:

```zirk
import { UDPSocket } from std.net::udp;
import { println } from std.io::stdout;

fn main(): Void {
    match UDPSocket.bind("udp://127.0.0.1:9000") {
        Ok(socket) => {
            match socket.receive(65507 as UInt64) {
                Ok(datagram) => {
                    println(datagram.peer());
                    match socket.send_to(datagram.bytes(), datagram.peer()) {
                        Ok(_) => println("reply sent");
                        Error(error) => println(error.to_string());
                    }
                }
                Error(error) => println(error.to_string());
            }
            _ = socket.close();
        }
        Error(error) => println(error.to_string());
    }
}
```

An unconnected socket uses `send_to` and `receive_from`; a connected UDP socket
uses `send` and `receive` while retaining datagram semantics.
Datagram size, queue depth, and multicast membership are bounded resources.

### Broadcast and multicast

| Operation | Requires |
| --- | --- |
| `send_broadcast(bytes, "udp://255.255.255.255:port")`, or the broadcast address of one of the host's networks | A socket configured with `broadcast: true`, consent for that destination, and broadcast consent for it. |
| `join_multicast(group)` / `leave_multicast(group)` | Consent `udp-multicast://group`; the host picks the interface. |
| `join_multicast_on(group, interface)` / `leave_multicast_on` | Consent `udp-multicast://group%interface`. |

This changes earlier behavior: `send_broadcast` now requires the `broadcast`
option. A network's own broadcast address, such as `192.168.1.255` on a `/24`,
is treated the same as the limited one by every send operation.

Without the option, sending to a broadcast address returns
`AddressNotAllowed` and sends nothing. Multicast datagrams stay on the local
network unless `multicast_hops` is raised. Closing a socket ends its
memberships. `UDPError`
reports denied destinations, timeouts, cancellation, capacity, and transport
failures; `UDPResourceError` is returned by close and membership operations.

## TLS

The current preview exposes authenticated `TLSStream.connect` and
`TLSStream.connect_with_trust_roots` operations. The default uses system trust
roots, validates the certificate chain and host name, sends SNI, and negotiates
TLS 1.3. TLS 1.2 can be enabled only through the explicit trust-root overload.
Server-side TLS uses `TLSListener.bind` with the certificate chain and the
private key that the caller supplies. Each one is a DER value or the bytes of a
PEM file, and one PEM file can hold the whole chain. A key protected with a
password is not accepted. `TLSError.InvalidServerIdentity` says that the
certificate or the key cannot be used, and `TLSError.KeyMismatch` that the key
belongs to another certificate.

A server starts with an expired certificate, and its clients refuse it.
`TLSCertificate.read(file)` reads the first certificate of a DER value or a PEM
file, and `valid_from()` and `valid_until()` are `Instant` values:

```zirk
match TLSCertificate.read(chain) {
    Ok(certificate) => {
        if certificate.valid_until() < Instant.now() { println("expired"); }
    }
    Error(error) => println(error);
}
```

`TLSListener.bind` creates a general TLS listener without advertising
an application protocol. For an HTTP server, use
`TLSListener.bind_for_http(endpoint, certificate_chain_der, private_key_der,
allow_tls12)`: it advertises `h2` and `http/1.1` through ALPN so
`HTTPServer.serve_tls` or `HTTPRouter.serve_tls` can select the negotiated
protocol. `HTTPServer.bind_tls` is the HTTP-facing convenience constructor for
the same listener setup. Both listener constructors validate the explicit
identity and request/check exact consent under `network.listen` before binding.
TLS 1.2 remains opt-in through the `allow_tls12` argument.

`accept` returns the next peer that completes its handshake, so connections can
come back in a different order than they arrived. While it waits, a listener
runs up to 128 handshakes at once, each for at most 30 seconds: a peer that
connects and stays silent does not hold up the others.

```zirk
import { TLSStream } from std.net::tls;
import { println } from std.io::stdout;

fn main(): Void {
    match TLSStream.connect("https://example.com") {
        Ok(stream) => {
            println(stream.is_closed());
            _ = stream.close();
        }
        Error(_) => println("TLS connection failed");
    }
}
```

The trust-root overload accepts explicit DER roots and an opt-in TLS 1.2 flag.
`TLSStream.connect_with_alpn(endpoint, protocols)` uses system trust roots and
TLS 1.3 while sending the caller's ordered ALPN identifiers.
`TLSStream.connect_with_options(endpoint, roots_der, allow_tls12, protocols)`
combines those settings; an empty roots array selects system roots. After the
handshake, `stream.negotiated_alpn()` returns
`Result<TLSNegotiatedALPN, TLSError>`; `TLSNegotiatedALPN` distinguishes
`Negotiated(protocol)` from `NotNegotiated`.
The runtime accepts
at most 16 unique printable ASCII identifiers, each at most 255 bytes, with a
1 KiB aggregate limit; invalid lists fail before socket creation. Certificate
validation cannot be disabled by a general-purpose `insecure` switch. The
`TLSStream.connect_with_client_identity(endpoint, roots_der,
client_certificate_chain_der, client_private_key_der, allow_tls12, protocols)`
overload presents an explicit DER client identity to servers that require
mutual authentication. The key is not discovered from the environment or a
file; the runtime bounds and clears its temporary DER copy after constructing
the TLS signer. The signer remains private to the stream's TLS configuration.
For servers, `TLSListener.bind_with_client_auth(endpoint,
certificate_chain_der, private_key_der, client_roots_der, allow_tls12)` requires
an explicit non-empty DER trust-root list and rejects clients that do not
present a valid certificate chain. On an authenticated stream,
`peer_certificate_sha256()` returns the lowercase SHA-256 fingerprint of the
validated peer leaf certificate through
`TLSPeerCertificateFingerprint.Sha256(value)`, or reports
`TLSPeerCertificateFingerprint.Unavailable` when no peer certificate is
available for that TLS role. Both methods retain TLS failures in `Error`.
TLS key logging is not available.

### `TLSConfiguration`

`TLSConfiguration.create(...)` gathers the settings in one immutable value and
validates them. Every parameter is optional:

| Parameter | Meaning |
| --- | --- |
| `roots` | DER trust roots; the platform store when absent. A listener given roots requires a client certificate. |
| `certificate_chain`, `private_key` | The identity, both or neither. A listener requires it. |
| `protocols` | ALPN identifiers, in order. |
| `server_name` | The name a client sends and verifies instead of the endpoint's host. |
| `min_protocol`, `max_protocol` | `TLSVersion.Tls13` by default; `TLSVersion.Tls12` must be chosen. |
| `resumption` | Off by default. |

It is accepted by `TLSStream.connect_with_configuration`,
`TLSListener.bind_with_configuration`, and
`tcp.upgrade_tls_with_configuration`. The older methods are unchanged.

With resumption, sessions are kept in memory, at most 32 for each value and for
at most 64 values, and only the value that received a session can resume it, so
two identities or two sets of trust roots never share one. No early data is
sent. `stream.resumed()` tells whether a handshake resumed a session. A
configuration prints as `TLSConfiguration(<redacted>)`.
What a configuration holds, the private key included, cannot be read back from
it: it runs the connection, the listener and the upgrade itself.

The TLS stream preserves backpressure, cancellation, and resource ownership. A
failed or canceled handshake closes resources it owns. When an existing TCP
stream is upgraded, a validation or permission error occurs before ownership
transfer; after the handshake starts, the TCP stream belongs to the TLS attempt
and cannot return to plaintext use.

## Local sockets

`LocalStream` and `LocalListener` provide task-owned inter-process byte
streams. Unix targets use domain sockets; Windows uses named pipes with the
`npipe://./pipe/name` endpoint form. Connect and listen require distinct exact
endpoint grants. When a Unix endpoint is a symbolic link, connecting also
requires the grant of the socket it leads to. Reads and writes are bounded, `read` reports EOF through
`LocalReadResult.End`, and closing a listener removes only the socket entry it
owns. `LocalListener.bind` requires an explicit
`LocalStaleEndpointPolicy`: `RejectExisting` is the usual choice;
`RemoveStaleSocket` removes only an inactive Unix socket entry. Windows named
pipes do not support stale filesystem cleanup.

```zirk
import { LocalListener, LocalStaleEndpointPolicy } from std.net::local;
import { println } from std.io::stdout;

match LocalListener.bind("unix:///tmp/zirk.sock", LocalStaleEndpointPolicy.RejectExisting) {
    Ok(listener) => {
        match listener.accept() {
            Ok(stream) => { _ = stream.close(); }
            Error(error) => println(error.to_string());
        }
        _ = listener.close();
    }
    Error(error) => println(error.to_string());
}
```

## Network-interface snapshots

`NetworkInterfaces.snapshot()` requires the explicit runtime permission
`network.inspect.interfaces` and returns a point-in-time list of typed
`NetworkInterfaceAddress` records. Each record includes the interface name and
index, operational status, loopback and point-to-point flags, IP address,
prefix length, and an optional scope ID for IPv6 link-local addresses. The
snapshot is bounded and sorted deterministically. Inspection grants no
permission to connect, listen, or select a network interface.

```zirk
import { NetworkInterfaces } from std.net::interfaces;
import { println } from std.io::stdout;

match NetworkInterfaces.snapshot() {
    Ok(addresses) => {
        for address in addresses {
            println(address.name + " " + address.address.as_string());
        }
    }
    Error(error) => println(error.to_string());
}
```

Raw sockets, packet capture, Ethernet frames, DHCP, BGP, VPN construction, Tor,
QUIC, and general kernel-network administration are not part of the current
`std.net` preview.

## Capability requirements and consent

`.zkinit` uses one finite `requires` list for both applications and packages:

```text
requires {
    network.connect;
    network.listen;
    network.udp.send;
    network.udp.listen;
    network.local.connect;
    network.local.listen;
    network.inspect_interfaces;
}
```

These entries declare which network operations may be attempted. They do not
store host/port scopes or consent. At the protected operation, the runtime
checks the exact origin, address and port, UDP destination, local endpoint, or
interface request. An interactive first use displays that resource and its
requester and accepts `y/n`; no-TTY execution denies the operation immediately.

`network.connect` and `network.listen` are independent. DNS answers, redirects,
reconnects and proxy origins are checked at their connection boundaries. A
listener configured dynamically asks for its concrete bind address and port;
port `0` is scoped to an ephemeral bind on the selected address. UDP send/listen,
local connect/listen, and interface inspection remain separate capabilities.

The currently enforced native network APIs include HTTP, TCP, UDP, local
sockets, and interface snapshots. Exact consent is stored outside the project
in a signed user-owned record. See [permission approval and audit](../03-projects/14-permission-approval-and-audit.md).

## Errors, limits, and portability

The current preview exposes `AddressError`, `DNSError`, `TCPError`, `TLSError`,
`UDPError`, `LocalError`, `NetworkInterfaceError`, `TCPReadResult<T>`,
`TLSReadResult<T>`, `LocalReadResult<T>`, `TCPResourceError`,
`TLSResourceError`, and `UDPResourceError`. Operation results distinguish permission denial, invalid
addresses, disallowed resolved addresses, DNS failure and answer limits,
transport errors, capacity limits, timeout, cancellation, closed resources,
and wrong-task ownership where applicable. Closing a resource wraps its
transport error in the corresponding resource error. `TCPResourceError` and
`TLSResourceError` implement `Error`; their public constructors accept the
matching transport error enum, while `message()`, `code()`, and `cause()` expose
the standard error interface.

UDP datagrams are capped at 65,507 bytes for IPv4 and 65,527 bytes for IPv6.
TCP and local stream reads and writes are capped at 1 MiB per call. Interface
snapshots are capped at 256 address records and 256 UTF-8 bytes per interface
name; exceeding a bound returns an error rather than a partial list. The
runtime also bounds DNS answers and resource-handle registries. These limits
are runtime policy and are not publicly configurable.

### Platform cause

`NetworkCause.last()` from `std.net::cause` returns the operating system's side
of the calling task's last failed network operation, or `null`. The resource
errors also return it from `cause()`.

| Method | Value |
| --- | --- |
| `category()` | `connection_refused`, `connection_reset`, `connection_aborted`, `not_connected`, `address_in_use`, `address_not_available`, `network_unreachable`, `host_unreachable`, `network_down`, `broken_pipe`, `timed_out`, `permission_denied`, `not_found`, `unexpected_end`, or `other` |
| `os_code()` | The host's error number, or 0 when it reported none. It differs between platforms. |
| `attempts()` | The category of each failed attempt of one connection. |

A cause never holds an address, a name, or a credential. Read it before the
next network operation of the same task.

---

**Previous:** [← Parallel CPU operations](10a-std-parallel.md) · **Next:** [std.http →](12-std-http.md)
