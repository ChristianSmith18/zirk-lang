## Why

The nine bundled standard libraries work, but none fulfills its whole contract: documented operations are missing, some are synchronous only, and a few platform cases return `Unsupported`. This change closes the concrete gap list of each library so that "delivered" means the documented contract is available.

## What Changes

- **Every library**: each member its reference tables list as `specified`, `target API`, or `not implemented` is delivered, so no table keeps such a row.
- **`std.collections`**: eager `flat_map`, `take`, `skip`, `any`, `all`, `find`, `position`, `zip`, `sort_with`, and family conversions; the lazy `Iterator` adapter catalog; the remaining `Map` key, `Map` value, and `Set` element compositions; the missing `Array`, `List`, `Map`, `Set`, and `Range` members; equality; and read-only views.
- **`std.fs`**: single-file copy, move, and removal; asynchronous create, copy, move, remove, metadata, link, and temporary operations; on Windows, locks, watchers, temporary resources, and no-replace moves.
- **`std.path`**: `stem`, `extension`, their `with_*` forms, `same_file`, path styles, and paths that are not valid Unicode.
- **`std.io`**: asynchronous reads and writes, and the new `std.terminal` package with styles, capabilities, cursor, raw mode, and progress.
- **`std.time`**: `Date` and `DateTime` plus or minus `Period`; system, monotonic, and manual clocks; named `Duration` construction, `Duration.parse`, and localized durations; parsing with a pattern; `Period` composition; local-zone discovery; the remaining `ZonedDateTime` members; and timer resources with explicit policies.
- **`std.json`**: asynchronous reading and writing, and the incremental reader in the browser.
- **`std.environment`**: verified redaction of secrets in every existing value-output sink.
- **`std.net`**: MX, TXT, SRV, CNAME, and reverse DNS; DNS over TLS and over HTTPS, DNSSEC validation, and a bounded DNS cache; concurrent address attempts; socket options and timeouts, broadcast, and multicast; one typed TLS configuration with session resumption; the `Net.*` namespace; `HostName`, `Port`, `NetworkPrefix`, and IPv6 scopes.
- **`std.http`**: URL component access and construction, query and named path parameters, caller-supplied and persistent cookies, and TLS client identity, also for WebSocket; stacked content codings; structured redirect history and the final URL; configurable retries and server limits; and `response.json<T>()`.

No existing call changes meaning. New `Iterator` adapter names become visible on every type that implements `Iterator<T>`; a method the type declares itself takes precedence.

Out of scope:
- concurrent HTTP serving, hostile HTTP/2 and HTTP/3 tests, output buffering, `std.testing`, `std.process`, `std.crypto`, `std.system`, `std.sync`, and generators, which belong to `harden-optimize-complete-zirk`;
- terminal user-interface widgets, process-wide cookie stores, decorator-based HTTP middleware, preemption of CPU-only handlers, and SSE or WebSocket through the browser host, none of which the standard-library specification requires.

Public impact: this changes public documentation, syntax examples, normative semantics, feature status, limitations, and roadmap content. `../zirk-lang-site` is an impacted companion repository and must be synchronized from the final committed revision.

## Capabilities

### New Capabilities
- `zirk-terminal`: terminal capabilities, styles, cursor, raw input, and progress.

### Modified Capabilities
- `zirk-collections`: eager operations, lazy adapters, conversions, structural members, equality, ranges, and views.
- `map-collections`: remaining key and value compositions and members.
- `set-collections`: remaining element compositions and members.
- `zirk-filesystem`: extended path operations, physical identity, native spellings, and single-file operations.
- `zirk-filesystem-advanced`: complete asynchronous counterparts and Windows support.
- `zirk-standard-streams`: asynchronous stream operations.
- `zirk-temporal-types`: direct `Period` arithmetic, clocks, duration construction and localization, pattern parsing, zone members, and timer resources.
- `zirk-standard-library`: asynchronous JSON adapters.
- `zirk-browser-compiler`: incremental JSON reading in the browser.
- `zirk-environment`: sink-specific redaction coverage.
- `zirk-networking`: typed DNS records, encrypted resolvers, DNSSEC, connection attempts, TLS configuration, address values, scopes, options, and timeouts.
- `zirk-http`: URL components, parameters, cookies, client identity, content codings, redirect history, retries, and server limits.

## Impact

- `stdlib/std/**`, a new `stdlib/std/terminal`, and the crates `zirk-sema`, `zirk-ir`, `zirk-codegen-llvm`, `zirk-runtime`, `zirk-runtime-core`, `zirk-interpreter`, `zirk-browser`, `zirk-cli`, `zirk-ide`, `zirk-lsp`, and `zirk-dap`.
- One new dependency is expected, for DNS records, encrypted resolvers, and DNSSEC; it must pass the license and advisory checks.
- Built on the integration branch of `harden-optimize-complete-zirk`; protected operations wait for its requester-bound consent.
- Companion repository: `../zirk-lang-site`.
