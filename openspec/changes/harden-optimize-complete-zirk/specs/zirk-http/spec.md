## ADDED Requirements

### Requirement: Serving isolates connection failures and idle peers

`serve_forever`, `serve_many`, and `serve_and_close` SHALL serve admitted connections concurrently within the configured limits. An idle, slow, malformed, or failed connection SHALL NOT delay requests on other admitted connections beyond those limits and SHALL NOT end the serving loop. The default deadline to receive request headers SHALL be at most 10 seconds and SHALL be configurable. A bounded entry point SHALL count each finished connection once, whether it succeeded or failed.

#### Scenario: Idle peer
- **WHEN** one client opens a connection and sends nothing while another sends a valid request
- **THEN** the second client receives its response without waiting for the first client's deadline

#### Scenario: Malformed request to a bounded server
- **WHEN** a server configured for ten connections receives one malformed request
- **THEN** that connection is closed or answered with an error and the server accepts the remaining nine

#### Scenario: Connection limit is one
- **WHEN** the configured connection limit is one
- **THEN** connections are served one at a time
