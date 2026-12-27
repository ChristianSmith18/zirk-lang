## Context

See `proposal.md` for motivation. Constraints that shape the approach:

- Public sources live in `stdlib/std`; `_native` declarations bind to a closed registry in `zirk-sema/src/stdlib.rs` and `zirk-codegen-llvm/src/runtime.rs`. Package lists are repeated in `zirk-cli/src/modules.rs` and `zirk-browser/src/lib.rs`.
- Collection and temporal types are compiler-owned: a new method touches the checker, lowering, code generation or the runtime, and the interpreter.
- `checker.rs`, `lower.rs`, and `emit.rs` are edited at the same time by `harden-optimize-complete-zirk`, which is also changing permissions, the collector, and HTTP serving loops.
- Zirk has no `async fn`. A call that waits suspends its task, so "asynchronous" means that sibling tasks progress during the wait.
- This Mac runs macOS and Linux (container) tests. Windows can only be type-checked here.

## Goals / Non-Goals

**Goals:** close every listed gap with a test that fails without it; keep native and interpreter results equal; leave each library with no undocumented `Unsupported` result on a declared target.

**Non-Goals:** new language syntax, a second JSON tree, public capacity controls for collections, and claiming Windows behavior without a Windows run.

## Decisions

**D1. `_async` names a suspending counterpart.** An operation that has a blocking form gets a sibling with the suffix, the same signature, and the same typed result. This is the convention `std.fs` already uses. Alternative considered: making existing calls suspend; it would change scheduling for current programs.

**D2. The iteration contract stays one method, and adapters are derived from it.** `Iterator<T>` keeps `next(): Iteration<T>`. Every implementer receives the lazy catalog, so generators only have to implement `next`. Adapters own their source, hold constant state, and stay `Done`. A method declared by the implementing class wins over an adapter of the same name. Outcome of the vertical slice: the adapters are generic Zirk classes and functions in `stdlib/std/collections/pipeline.zrk`, and the checker routes a `receiver.name(args)` call that no declared method serves to the matching function, specialized like any generic. The file is loaded only for sources that name an iterator or call one of the eager members, so other programs do not compile it; only the placeholders the language cannot express (versions, range access, operators over `T`, native errors) are lowered by the compiler. Alternative considered: separate adapter functions; they would not chain as documented.

**D3. Eager operations keep the receiver's family**, as `map` already does: `Array` gives `Array`, `List` gives `List`. `Range` and iterators materialize to `List`. `take` and `skip` clamp to the length; a negative count raises `InvalidArgumentError`. `sort_with` takes a comparator returning a signed integer, is stable, and works in place like `sort`.

**D4. Admission of keys is by capability, not by shape.** A key or element is accepted when all its components have canonical equality, hashing, storage, and tracing, computed recursively. Intersections are admitted when every member is admitted, and use the merged structural layout. Resources, callables, and `Dynamic` stay rejected with a diagnostic that names the component. Records are rejected too, at any depth: a record can be changed through another alias even when the declared type shows only immutable properties, so its content is not a stable key; the diagnostic suggests a tuple. Alternative considered: identity keys for records, rejected because two equal-looking records would be distinct keys.

**D5. Paths that are not Unicode travel in a tagged spelling.** A path cannot contain NUL on any target, so a value that starts with NUL marks an encoded native spelling. Only the runtime's path codec creates and decodes it, and all lexical operations, permission checks, and host calls go through that codec. `as_string()` returns a lossy display form for such a path, `to_text()` returns `null`, and `native_bytes()` round-trips. Alternative considered: storing bytes next to the string; every filesystem binding would need a second parameter.

**D6. `same_file` compares identity of open objects** (device and inode, or Windows volume and file index), after metadata authorization of both paths. It never compares spellings.

**D7. Terminal control is a separate package, `std.terminal`.** `std.io` stays free of control sequences. Output styles degrade to plain text when the destination is not a terminal or `NO_COLOR` is set. Raw mode is a `Resource`, so the previous mode is restored on every exit path, including cancellation, a thrown error, and a termination signal.

**D8. Clocks are values that implement one contract.** `Clock.system` yields `Instant`. `Clock.monotonic` yields `MonotonicInstant`, a distinct type that only supports differences and ordering, so wall and elapsed time cannot be mixed. `ManualClock` advances only on request. Current-value constructors accept an optional clock and default to the system clock.

**D9. `Period` arithmetic applies years and months, clamps to the last valid day, then applies weeks and days.** `Date ± Period` is a `Date` and `DateTime ± Period` is a `DateTime`. Out-of-range results raise the same error as existing `Date` arithmetic. This reuses the calendar routine behind `TimeShift`.

**D10. Localized durations use the CLDR data line already bundled.** Unit names cover the locales that civil formatting supports, and an unsupported locale returns the same typed `LocaleError`. `humanize` keeps its default English output.

**D11. JSON file adapters live in a second module, `std.json::stream`.** `std.json::json` must not import `std.fs`. The module defines small source and sink contracts, provides file implementations, and reuses the bounded reader and writer. HTTP bodies and sockets adapt by implementing the contract.

**D12. DNS record queries are authorized as the exact resource `dns://<name>` under `network.connect`.** By default they use the system's configured resolvers, through a maintained resolver library, with the bounds and cancellation that `DNS.resolve` has. No new capability is introduced. A record never grants authority to connect to the hosts it names.

**D13. A scoped IPv6 address is its own type.** `IPAddress` keeps rejecting zone suffixes. `ScopedIPv6Address` carries the interface, and its origin includes the scope, so consent names the interface. A candidate with an unapproved scope is still rejected.

**D14. Cookies persist only when the caller asks.** `CookieJar` is a value the caller owns and attaches to a client. It exports and imports a bounded document; writing it to a file is the caller's call through `std.fs`. Session cookies are excluded from export unless requested. Rendering a jar or cookie redacts values.

**D15. HTTP client identity reuses the `std.net::tls` identity path**, takes the private key once at client creation, and is sent only to origins listed with it.

**D17. An encrypted resolver is an explicit value.** `DNSResolver.system()`, `DNSResolver.over_tls(...)`, and `DNSResolver.over_https(...)` create resolvers; a query, a TCP or TLS connection, or an HTTP client accepts one, and the default is the system resolver. An encrypted resolver names its server by IP address and certificate name, so reaching it needs no earlier lookup. The server's origin needs `network.connect` consent like any other, in addition to consent for the queried name. A failure never falls back to an unencrypted query. Alternative considered: a process-wide setting; it would let one package redirect another's lookups.

**D18. DNSSEC is validated locally.** The validator starts at the bundled root trust anchor and reports `Secure`, `Insecure`, `Bogus`, or `Indeterminate`. The policy is `Off` (default, current behavior), `Report`, or `Require`. `Bogus` is always an error once validation is on; `Require` also rejects the other unsigned outcomes. The authenticated-data flag sent by a resolver is not treated as validation.

**D19. The DNS cache belongs to a resolver value.** Entries follow the record's TTL, absence follows the zone's negative TTL, and both have an upper bound in time, entries, and bytes. The key includes the DNSSEC policy. Lookups through the operating system's own call carry no TTL and are not cached. Consent is checked before the cache is read, and each address again before each attempt.

**D20. Connections to a host name race addresses** as RFC 8305 describes: families interleaved, staggered starts, a bounded number of attempts, and cancellation of the losers. Each address is authorized before its own attempt.

**D21. `TLSConfiguration` is one immutable value** for protocol bounds, trust, identity, ALPN, server name, and resumption, accepted by client, listener, and upgrade. Existing overloads delegate to it. Resumption is off unless enabled, stays in memory, is bounded, and is keyed by server name, trust, and identity. Early data is not offered. The server name can differ from the address but is always verified.

**D22. The reference tables are the completeness list.** Each `specified`, `target API`, or `not implemented` row of the nine libraries is delivered. A row that already works gets a test and a corrected label. `Array.fill` and the other in-place members keep the receiver's identity; copies use the existing clone contracts. When two tables name one operation differently, the name in the family's own table wins and the other text is corrected.

**D23. Read-only views copy nothing and check on use.** A view holds its source and the source's structural version. Reading after a structural change raises `ViewInvalidatedError`. A view offers no mutation, and storing one longer than its source is safe because it keeps the source alive. Alternative considered: a static lifetime; it needs new language rules.

**D24. Timer resources extend `Timer`.** `Timer.once` and `Timer.ticker` return `Resource` values whose `next()` suspends. Policies are `FixedRate` and `FixedDelay`. A fixed-rate tick carries scheduled and observed instants and the missed count; ticks are never queued. `Timer.after` and `Timer.every` do not change. Both accept a `ManualClock`.

**D25. HTTP additions reuse existing policy.** Stacked codings decode in reverse order under one shared budget. Status-based retries apply only to replayable requests with safe methods, honor `Retry-After` up to a bound, and are off by default. Server limits are one validated options value whose defaults are today's constants; it is written after the other change's serving work is integrated.

**D16. Work order and ownership.** Four agents at most, each in its own worktree on a `lib/<topic>` branch, building with four jobs. Wave 1: collections, time, filesystem and path, HTTP values. Wave 1 agents receive the added members of their library as a follow-up on the same branch. Wave 2, after the permission work of the other change is integrated: DNS, sockets, TLS configuration, HTTP policy, timer resources, JSON, streams and terminal, secrets, key compositions. Wave 3: Windows, documentation, full verification. Every branch is reviewed before it is merged into `lib/integration`.

## Risks / Trade-offs

- [Two changes edit the checker, lowering, and emitter] → merge the other integration branch into `lib/integration` before each wave and after each notice; do not reformat or move existing code.
- [Adapter names could shadow user methods] → the declaring class wins, covered by a test.
- [Per-type instantiation of adapters slows compilation] → only used adapters are instantiated; measure a program that uses none.
- [Tagged path spelling leaks to output] → one codec, and tests on every rendering boundary.
- [Raw mode survives a crash] → restore on signal and at process exit; a forced kill cannot be handled and is documented.
- [Windows code is written without a Windows machine] → type-check for the Windows target, keep those tasks open, and report them as unverified until a Windows run passes.
- [Local DNSSEC validation needs a correct clock and trust anchor] → report an expired or missing anchor as `Indeterminate`, bundle the anchor with its version, and test with signed fixture zones.
- [Racing addresses could contact an unapproved host] → authorize each address before its attempt, covered by a test with a mixed answer.
- [A resolver dependency adds code] → disable default features and measure binary size.

## Migration Plan

1. Merge each reviewed branch into `lib/integration`, then into the other change's integration branch when both are ready. Nothing is pushed without the owner's authorization.
2. Rollback is per merge commit; every addition is new surface.
3. Documentation and status change last, from passing tests, followed by the website synchronization.
