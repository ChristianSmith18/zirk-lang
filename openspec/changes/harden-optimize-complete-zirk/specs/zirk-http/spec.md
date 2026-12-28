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

### Requirement: Waits on a served peer are bounded

A server SHALL NOT wait without a deadline for a step that only the peer can complete, using the server's existing header, idle, transfer and drain limits. This covers WebSocket upgrades and sessions over HTTP/1.1 and HTTP/2, a multiplexed connection before and between requests, and a streamed body whose producer is idle. A slow peer that stays within those limits SHALL be served.

A multiplexed connection SHALL be held open only by requests in flight and their responses, not by protocol control traffic.

A response left untaken SHALL NOT cut off other responses on the same connection before one further transfer limit, and a peer that keeps taking data, however large the body, SHALL receive it whole.

#### Scenario: One stream of several is not read
- **WHEN** a peer takes one response of a multiplexed connection and never the other
- **THEN** the response being taken is delivered whole and the connection is then closed

#### Scenario: Large body taken slowly
- **WHEN** a large response takes longer than the transfer limit while each piece is taken within it
- **THEN** the whole body is delivered

#### Scenario: Control frames only
- **WHEN** a peer sends periodic control frames and no further request
- **THEN** the connection is closed at the idle limit

#### Scenario: Response never taken
- **WHEN** a peer requests a response and never grants the window to receive it
- **THEN** the connection is closed at the transfer limit

#### Scenario: Silent peer after a multiplexed handshake
- **WHEN** a peer of a server that serves several HTTP/2 requests on one connection sends no request
- **THEN** the connection is closed at the header deadline

#### Scenario: WebSocket peer stops during the upgrade
- **WHEN** a peer stops at any step before its session starts
- **THEN** the serving call returns within the configured limits

#### Scenario: Idle event stream that is not read
- **WHEN** the producer of an event stream is idle and the peer takes no queued data for the transfer limit
- **THEN** the body ends with an error and the producing task is cancelled

#### Scenario: Slow honest peer
- **WHEN** a peer sends or reads slowly and stays within each limit
- **THEN** every request, message and chunk is delivered
