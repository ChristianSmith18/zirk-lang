Every implementation task includes a test that fails without the change, in native and interpreted execution where both apply. Commands run through `./scripts/artifacts.py run -- …`. Each task updates the handbook chapter of its library in the same branch; status documents change only in group 11.

## 1. Collections (wave 1, `lib/collections`)

- [x] 1.1 Build one lazy adapter end to end on `Iterator<T>`, for a list and for a user class that only implements `next`, and record in `design.md` D2 which mechanism was used; verify deferred execution and declared-method precedence in both engines.
- [x] 1.2 Add eager `flat_map`, `take`, `skip`, `any`, `all`, `find`, `position`, and `zip` to `Array`, `List`, and `Range`; verify results, families, clamping, negative counts, and short circuits.
- [x] 1.3 Add stable `sort_with`; verify stability, a throwing comparator, and an inconsistent comparator.
- [x] 1.4 Add `to_list`, `to_array`, `to_set`, and `to_map` across families; verify order, duplicates, independence, and the diagnostic for keys that are not admitted.
- [x] 1.5 Deliver the lazy adapters; verify laziness, single pass, permanent `Done`, invalidation, chunk remainders, and collector stress.
- [x] 1.6 Deliver the iterator terminals; verify empty sources, `EmptyIterationError`, unequal `zip_exact`, and constant adapter storage over a long source.
- [x] 1.7 Deliver the remaining `Array` and `List` members: `fill`, `copy_from`, `remove_at`, `splice`, `clear`, slice replacement, and `sort_unstable`; verify bounds, unequal lengths, overlapping sources, and unchanged contents after a failure.
- [x] 1.8 Deliver the remaining `Map` and `Set` members: construction from values, checked `m[key]`, `get_or_insert_with`, `filter`, `map_values`, `map`, conversions, and `clone`; verify order, duplicates, a throwing factory, and independence.
- [x] 1.9 Deliver the `Range` members and content equality for every family; verify empty, descending, stepped, and extreme ranges, and equality of nested collections.
- [x] 1.10 Deliver read-only views and `windows_view`; verify shared reads, `ViewInvalidatedError`, a view that outlives its owner's binding, and rejected mutation.
- [x] 1.11 Accept `Iterable` and `Iterator` covariantly as documented; verify an assignment that is allowed and one that is rejected.

## 2. Time (wave 1, `lib/time`)

- [x] 2.1 Add `Date` and `DateTime` plus or minus `Period`; verify month ends, leap years, order of application, and range errors.
- [x] 2.2 Add `Clock`, `MonotonicInstant`, `Measurement`, and `ManualClock`, and the optional clock on current-value constructors; verify monotonicity, rejected mixing, manual advance, and browser denial of ambient clocks.
- [x] 2.3 Add named `Duration` construction and `Duration.parse`; verify round trips, signs, rejected calendar units, and overflow.
- [x] 2.4 Localize durations from bundled data; verify plural rules in at least `en`, `es`, `fr`, `ru`, and `ar`, an unsupported locale, and unchanged default output.
- [x] 2.5 Deliver the remaining `Duration` and `Period` members: `min`, `max`, `clamp`, remainder, `Period` addition, subtraction, negation, scaling, and exact length in a calendar context; verify signs, zero divisors, and overflow.
- [x] 2.6 Add pattern parsing to `Date`, `Time`, and `DateTime`, and `month_name`, `add`, `add_strict`, `at`, `to_datetime`, and `today(zone)` to `Date`; verify round trips with `format`, trailing input, repeated fields, and a clamped day.
- [x] 2.7 Add `TimeZone.UTC`, fallible `TimeZone.system()`, `Instant.utc()`, and the `ZonedDateTime` members for current time, component replacement, `Period` arithmetic, and formatting; verify overlaps, gaps, and a host without a valid zone.
- [x] 2.8 Add typed weekday, unit, overlap, and gap values accepted beside the current strings; verify equal results for both forms.
- [x] 2.9 (wave 2) Add timer and ticker resources; verify both policies, missed counts, cancellation, close while waiting, and a manual clock.

## 3. Paths and files (wave 1, `lib/files`)

- [x] 3.1 Add `stem`, `extension`, `with_name`, `with_stem`, `with_extension`, and `PathStyle`; verify hidden files, compound extensions, roots, trailing separators, and Windows paths on another target.
- [x] 3.2 Add `Path.same_file`; verify hard links, symbolic links, absence, and denial of either path.
- [x] 3.3 Add `File.copy`, `File.move`, and `File.remove`; verify existing destinations, self-copy through a link, interruption, cross-device moves, and both authorities.
- [x] 3.4 Add the missing `_async` counterparts; verify sibling progress, cancellation before start, and equal results and authority.
- [x] 3.5 Preserve native paths that are not Unicode through one codec; verify iteration, opening, watching, exact authorization, escaped prompts, and round trips in a Linux container.

## 4. HTTP values (wave 1, `lib/http`)

- [x] 4.1 Add URL component access, the builder, and `with_*`; verify encoding once per component, IPv6 hosts, default ports, rejected credentials, and round trips.
- [x] 4.2 Add query-parameter access and named path parameters with typed reads; verify repetition, malformed encoding, limits, and conflicts between patterns.
- [x] 4.3 Add `Cookie` and `CookieJar` with export and import; verify domain and path matching, public suffixes, tampered documents, bounds, and redaction.
- [x] 4.4 Add client identity bound to exact origins; verify a mutual-TLS server over HTTP/1.1, HTTP/2, and HTTP/3, redirects, pool isolation, and invalid keys.
- [x] 4.5 Extend client identity to WebSocket; verify `wss` over HTTP/1.1 and HTTP/2, and an unlisted origin.
- [x] 4.6 Decode stacked content codings in both directions; verify order, depth, total expansion, truncation, and an unknown coding.
- [x] 4.7 Expose the final URL and structured redirect hops; verify redaction in rendering, JSON, and errors.
- [x] 4.8 Add a retry policy with backoff and status selection; verify `Retry-After`, bounds, rejected methods, cancellation while waiting, and unchanged defaults.
- [x] 4.9 (wave 2) Add server limits for headers, body, parts, and handler time; verify each limit, invalid values, and unchanged defaults in every serving method.
- [x] 4.10 (wave 2) Add `response.json<T>()`; verify equal results and errors to `decode_json<T>(response)`.

## 5. Networking (wave 2, `lib/net`)

- [x] 5.1 Add the typed address values and `NetworkPrefix`; verify canonical text, IDNA, port bounds, host bits, and family separation.
- [x] 5.2 Add typed DNS records and reverse lookup; verify every record type, absence, alias loops, oversized answers, cancellation, and denial against a local fixture resolver.
- [x] 5.3 Add socket options and timeouts; verify each option on loopback, invalid values before any effect, and stream use after a read timeout.
- [x] 5.4 Add scoped IPv6 connections; verify consent that names the interface, and rejection of an unapproved scope.
- [x] 5.5 Add `DNSResolver` with DNS over TLS and over HTTPS, and accept it in queries, connections, and HTTP clients; verify against local servers a wrong certificate, a lost server, no unencrypted fallback, and both consents.
- [x] 5.6 Validate DNSSEC locally with the three policies; verify with signed fixture zones a valid chain, a tampered record, an expired signature, an unsigned zone, denial of existence, and a resolver that falsely claims validation.
- [x] 5.7 Add the bounded positive and negative cache; verify expiry, bounds, separation by policy, and a revoked consent on a cached name.
- [x] 5.8 Race addresses for host-name connections; verify an unreachable first address, cancellation of losers, and that no unapproved address is contacted.
- [x] 5.9 Add `TLSConfiguration` with session resumption; verify resumption, isolation between identities and trust settings, an overridden server name that is still checked, and unchanged results of the existing overloads.
- [x] 5.10 Add broadcast, multicast, and the required size of a truncated datagram; verify group membership, scope limits, and separate consent.
- [x] 5.11 Add the `Net.*` namespace and the platform cause in network errors; verify equal symbols from both import forms and no sensitive data in causes.

## 6. JSON (wave 2, `lib/json`)

- [x] 6.1 Add `std.json::stream` with source and sink contracts and file implementations; verify arbitrary splits, limits, failures on either side, cancellation, and bounded memory.
- [x] 6.2 Run the incremental reader and writer in the browser; verify parity in the browser behavior suite.

## 7. Streams and terminal (wave 2, `lib/terminal`)

- [x] 7.1 Add asynchronous standard-stream operations; verify sibling progress, cancelled reads without loss, mixed reads, and order.
- [x] 7.2 Add `std.terminal` capabilities and styles; verify color reduction, `NO_COLOR`, redirected output, and escaped content.
- [x] 7.3 Add cursor, screen, raw mode, and key events; verify in a pseudo-terminal that every exit path restores the mode, including signals.
- [x] 7.4 Add the progress display; verify known and unknown totals, redraw limits, interleaved lines, and redirected output.

## 8. Secrets (wave 2, `lib/secrets`)

- [x] 8.1 Inventory every sink that can render a value, with its code location, and add a redaction test for each; verify that removing the redaction makes each test fail.
- [x] 8.2 Correct every sink that fails, including debugger evaluation and JSON serialization; verify with nested, derived, captured, and thrown values.

## 9. Key and value compositions (wave 2, `lib/keys`)

- [ ] 9.1 Compute key admission recursively by capability and admit intersections and structural compositions, rejecting records at any depth (D4); verify generated nested combinations in both engines and collector stress.
  Delivered: admission, rejection and generated combinations in both engines. Not ticked: a union with a tuple, intersection or generic-enum member does not compile yet, and widening a union or a nullable value into a larger union fails in the compiler, so those combinations are not covered. Collector stress passes for the delivered combinations.
- [x] 9.3 Keep every distinct element of a set, and every key of a map, whose type is a union that mixes text and numbers; verify 40 strings with 40 integers, lookup, removal, and iteration in both engines.
- [x] 9.2 Close the remaining `Map` value layouts; verify each previously rejected layout, or a diagnostic that names the component.

## 10. Windows (wave 3, `lib/windows`)

- [x] 10.1 Implement locks, watchers, temporary resources, and no-replace moves on Windows; verify that the runtime and its tests type-check for `x86_64-pc-windows-msvc`.
- [ ] 10.2 Run the filesystem, path, and terminal suites on Windows; verify a passing run, once the owner authorizes one.

## 11. Consolidation and publication

- [x] 11.0 Check every reference table of the nine libraries; verify by script that no row is still marked `specified`, `target API`, or `not implemented`.
- [x] 11.1 Exercise every library from a program written only against its handbook chapter; verify that each documented operation exists and behaves as described.
- [x] 11.2 Reconcile the standard-library specification, handbook, index, feature catalog, limitations, and roadmap with delivered behavior; verify that each changed row names a passing test.
- [ ] 11.3 Run the full local verification with CI's environment and the filesystem suite in a Linux container; verify that all pass.
- [ ] 11.4 Commit the documentation, run `./scripts/sync-website-content.sh` with a reviewed `--audit-date`, review the `zirk-lang-site` diff, and validate both repositories; verify that both revisions are recorded.
- [ ] 11.5 Remove the worktrees, branches, and build artifacts of this change; verify with `git worktree list` and `./scripts/artifacts.py status`.
