## ADDED Requirements

### Requirement: A response accepts one more header

`HTTPResponse.add_header(name, value)` SHALL add a validated header to an existing response and keep the ones it has. It SHALL reject invalid and transport-owned names, invalid values, `Set-Cookie`, and headers over the limits, leaving the response unchanged.

#### Scenario: CORS middleware

- **WHEN** a middleware calls `add_header("Access-Control-Allow-Origin", origin)` on the response of `next`
- **THEN** the client receives that header together with the original ones

### Requirement: A class provider receives its dependencies through its constructor

A `provider` record emitted for a class SHALL match its dependencies, in order, with the parameters of a constructor of that class; with several constructors, with the first one that takes them. A dependency of another type, and a required parameter without a dependency, SHALL be compile-time errors.

#### Scenario: Controller with a service

- **WHEN** a class declares `construct(private items: ItemsService)` and its decorator emits a provider with the dependency `ItemsService`
- **THEN** each object the program creates for it receives the `ItemsService` of its scope

### Requirement: A server identity can be PEM

A listener with TLS SHALL accept its certificate chain and its private key as DER values or as the bytes of PEM files, and one file MAY hold the whole chain. A key that belongs to another certificate MUST have an error of its own, different from the one of a certificate or a key that cannot be read.

#### Scenario: Files of a certificate authority

- **WHEN** a program passes the bytes of `fullchain.pem` and `privkey.pem` to `HTTPServer.bind_tls`
- **THEN** the listener presents every certificate of the file

#### Scenario: Key of another certificate

- **WHEN** the key is valid and is not the one of the certificate
- **THEN** the error is `HTTPError.KeyMismatch`

### Requirement: The server limits the body that a route reads

A route SHALL read, as bytes, text, JSON, form or multipart, any body that `max_body_bytes` accepts. A body whose announced length is over that limit SHALL be refused without waiting for a peer that sends nothing.

#### Scenario: Two megabytes in JSON

- **WHEN** the limit is 16 MiB and a client sends 2 MB of JSON
- **THEN** the route receives the value

#### Scenario: A peer that announces and does not send

- **WHEN** `Content-Length` is over the limit and the body does not arrive
- **THEN** the client receives 413 in about half a second

### Requirement: A port that is taken has its own error

`HTTPServer.bind`, `bind_tls` and `serve_http3` SHALL answer `HTTPError.AddressInUse` when the operating system says that the address is in use.

#### Scenario: Two listeners

- **WHEN** a program binds the same port twice
- **THEN** the second result is `HTTPError.AddressInUse`

### Requirement: A program can read the dates of a certificate

`TLSCertificate.read` SHALL give the start and the end of the validity of the first certificate of a DER value or a PEM file, and an error for anything else.

#### Scenario: Warn before the end

- **WHEN** a server reads its `fullchain.pem`
- **THEN** `valid_until()` is the end of its own certificate, not of the ones that signed it

### Requirement: An unknown content encoding has its own answer

A server SHALL answer 415 to a request whose `Content-Encoding` it does not decode, through the function of `on_rejection` when the router has one, and 400 to a body that does not match a known encoding.

#### Scenario: A body in zstd

- **WHEN** a client sends `Content-Encoding: zstd` to a router with `on_rejection`
- **THEN** that function receives a rejection with the status 415 and an empty body
- **AND** without the function the client receives 415

### Requirement: A kept HTTP/2 connection carries simultaneous requests

The server methods that keep connections SHALL answer simultaneous requests over one HTTP/2 connection, each independently of the others, whether TLS negotiated HTTP/2 or the client began with it without TLS. They SHALL bound the simultaneous requests, the memory of their bodies and the tasks of the program, and SHALL refuse a request that they cannot take with `REFUSED_STREAM`, so that the client may send it again.

#### Scenario: A browser opens a page
- **WHEN** a client sends ten requests at the same time over one HTTP/2 connection
- **THEN** each one gets its own answer, over that connection

#### Scenario: Prior knowledge
- **WHEN** a client without TLS begins a connection with the HTTP/2 preface
- **THEN** the server answers with HTTP/2
- **AND** HTTP/1.1 clients of the same port are answered as before

#### Scenario: One request is cancelled
- **WHEN** a client cancels one of the requests of a connection
- **THEN** its handler is cancelled, and the others are answered

#### Scenario: Shutdown with requests in flight
- **WHEN** the server is asked to stop while a connection has requests in flight
- **THEN** it takes no more, answers those and closes the connection

### Requirement: A route is judged by the places it shares
The check that lets a route run on another thread SHALL tell apart the fields of
a class, and what a request makes from what it shares. A change SHALL keep a
route on the thread of the program only when it can be of memory that the route
reaches from what it shares and that it reads or writes. A function value SHALL
be judged by every function of its type that can be the value, and a change that
happens only before the program serves SHALL NOT count.

#### Scenario: A scope that keeps the application
- **WHEN** a route makes an object that keeps the shared application, and writes only in that object
- **THEN** the route may run on another thread

#### Scenario: A list that the request makes
- **WHEN** a middleware makes a list of texts and adds to it, and the router that requests share has lists of the same type
- **THEN** the route may run on another thread
- **AND** it may not when that list can also be one that requests share

#### Scenario: A stored function that changes something shared
- **WHEN** a route calls the functions of a list and one of them changes a shared object
- **THEN** the route, and every route that reads that object, runs on the thread of the program

#### Scenario: What the program prepares
- **WHEN** the program fills a list before it serves, and nothing that runs while it serves changes the list
- **THEN** a route that reads the list may run on another thread

### Requirement: A thread answers a whole request where nothing needs the program
A server SHALL answer a request without the thread of the program when the
compiler proved that neither its route nor what runs around the routes needs that
thread. Status, headers, body, order of the middleware, and limits MUST be the
same as on the thread of the program. A route that needs the program SHALL run
there, one at a time with every other function that does. A machine with few
processors SHALL answer on all of them.

#### Scenario: Short routes and one that counts
- **WHEN** many connections ask at once for a route that only computes and for one that adds to a shared counter
- **THEN** every answer is right and the counter has the exact number of requests

#### Scenario: A middleware that writes
- **WHEN** a middleware changes an object that requests share
- **THEN** every request is answered from the thread of the program

### Requirement: A server keeps thousands of connections open
A server SHALL keep up to 8,000 connections open, and as many handlers in
progress, without configuration. `max_connections` and `max_handler_tasks` SHALL
accept up to 8,000. A connection beyond the limit SHALL wait until another one
ends, and MUST NOT stop the ones that are open.

#### Scenario: Requests that wait
- **WHEN** 4,000 clients ask at once for a route that waits 50 milliseconds
- **THEN** every one gets its answer, and the waits run at the same time

### Requirement: A route can receive a form while it arrives

`HTTPRouter.route_upload` SHALL give its handler the parts of a `multipart/form-data` body one after the other, with a limit of its own, and ask the client for no more than the handler reads. Middleware and steps MUST run before any of the body is received. The client SHALL have 30 seconds to send something and a least average of 1 KiB per second, and the time of the handler MUST NOT count while it waits for the client.

#### Scenario: A body larger than the memory

- **WHEN** a client sends 2 GiB to such a route
- **THEN** the handler reads all of it and the memory of the server stays bounded

#### Scenario: A client that stops

- **WHEN** the client sends nothing for 30 seconds
- **THEN** the handler gets `HTTPError.Timeout` and the answer is 408

### Requirement: A file of a form can go to a chosen folder

A file on disk SHALL go to the temporary directory of the system, without a permission, unless the program chooses its folder. In a chosen folder it MUST need `filesystem.write` there, and its name MUST NOT come from the client. It SHALL stay there only when the program keeps it, and a declared route SHALL keep it when its answer has a status below 400.

#### Scenario: The request ends well

- **WHEN** a route with a folder answers 200
- **THEN** the file is in that folder

#### Scenario: The request fails

- **WHEN** the same route answers 400, or the client leaves before the end
- **THEN** nothing of the file is in that folder

### Requirement: The client sends a body of any size

A body that a producer gives SHALL NOT have a limit for its whole size, and the client MUST keep no more than the fragments on their way. `HTTPHeaders.declare_body_size` SHALL send its size as `Content-Length`. The time of the producer MUST NOT count, and the time to answer SHALL start when the body ends.

#### Scenario: A file that goes on to another service

- **WHEN** a handler gives to the client the file that it is receiving
- **THEN** the other service receives it whole, and the memory of the program stays bounded

#### Scenario: Another size

- **WHEN** the producer gives more or less than the size that it declared
- **THEN** the request ends with `HTTPError.Protocol`, and the service does not get a complete body

### Requirement: A file of a form can be on disk while its request lasts

`HTTPUploadPart.store` SHALL write a part to a file with a random name, in a directory that only the user of the program can use. The program SHALL read and move that file without a permission for its path, and MUST have `filesystem.write` for the place where it moves it. What was not moved MUST go away when the request ends, also if it fails or is cut, and what a process left when it ended abruptly SHALL be removed by the next one.

#### Scenario: A file that is not kept

- **WHEN** a handler stores a part and answers
- **THEN** its path does not exist any more

#### Scenario: A destination without permission

- **WHEN** a handler moves the file to a path that the program may not write
- **THEN** it gets `FileError.PermissionDenied`, and the file goes away with the request

### Requirement: The bodies of a server share a bounded memory
A server SHALL bound what the HTTP/1.1 and HTTP/2 bodies of all its connections
hold together. A body of up to 64 KiB SHALL be received without waiting. A larger
one SHALL first take room for all it may need, in order of arrival, without being
read while it waits, and SHALL be answered `503` with `Retry-After` when it gets
none within 30 seconds.

#### Scenario: More large bodies than fit
- **WHEN** several connections send large bodies and only one fits
- **THEN** they are received one after the other, each is answered, and small ones do not wait

## MODIFIED Requirements

### Requirement: Multipart form parsing is bounded and binary safe

Servers SHALL parse `multipart/form-data` only when one valid content type and boundary are present. Parsing SHALL preserve part order, names, valid optional media metadata, and payload bytes; it SHALL reject malformed or duplicate part media headers and bound total body bytes, part count, boundary length, and per-part header bytes. Text before the first boundary SHALL be ignored. A submitted filename SHALL remain untrusted metadata and SHALL NOT be interpreted as a filesystem path. Parsing SHALL NOT write to the disk. Filename-bearing parts SHALL offer bounded offset reads and an explicit idempotent close, with no limit on files other than the part count.

#### Scenario: A multipart upload contains binary data and a path-like filename
- **WHEN** an approved route parses a bounded multipart request
- **THEN** it receives the exact binary bytes and original filename metadata in wire order
- **AND** no file is created

#### Scenario: A managed multipart upload is closed with its task
- **WHEN** a route reads a filename-bearing part through `read_temporary_upload`
- **THEN** each read is bounded and uses an explicit offset
- **AND** after an explicit close, which can be repeated, a read returns `HTTPError.BodyConsumed`
- **AND** nothing remains to clean when the task ends

#### Scenario: Multipart framing or limits are invalid
- **WHEN** a body has malformed framing, invalid disposition metadata, or exceeds a configured bound
- **THEN** parsing returns a typed protocol or limit error without exposing partial parts
