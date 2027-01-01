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
