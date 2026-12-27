Every implementation task includes a test that fails without the change, in native and interpreted execution where both apply. Commands run through `./scripts/artifacts.py run -- …`. Each task updates the handbook chapter of its library in the same branch; status documents change only in group 11.

## 1. Collections (wave 1, `lib/collections`)

- [ ] 1.1 Build one lazy adapter end to end on `Iterator<T>`, for a list and for a user class that only implements `next`, and record in `design.md` D2 which mechanism was used; verify deferred execution and declared-method precedence in both engines.
- [ ] 1.2 Add eager `flat_map`, `take`, `skip`, `any`, `all`, `find`, `position`, and `zip` to `Array`, `List`, and `Range`; verify results, families, clamping, negative counts, and short circuits.
- [ ] 1.3 Add stable `sort_with`; verify stability, a throwing comparator, and an inconsistent comparator.
- [ ] 1.4 Add `to_list`, `to_array`, `to_set`, and `to_map` across families; verify order, duplicates, independence, and the diagnostic for keys that are not admitted.
- [ ] 1.5 Deliver the lazy adapters; verify laziness, single pass, permanent `Done`, invalidation, chunk remainders, and collector stress.
- [ ] 1.6 Deliver the iterator terminals; verify empty sources, `EmptyIterationError`, unequal `zip_exact`, and constant adapter storage over a long source.

## 2. Time (wave 1, `lib/time`)

- [ ] 2.1 Add `Date` and `DateTime` plus or minus `Period`; verify month ends, leap years, order of application, and range errors.
- [ ] 2.2 Add `Clock`, `MonotonicInstant`, `Measurement`, and `ManualClock`, and the optional clock on current-value constructors; verify monotonicity, rejected mixing, manual advance, and browser denial of ambient clocks.
- [ ] 2.3 Add named `Duration` construction and `Duration.parse`; verify round trips, signs, rejected calendar units, and overflow.
- [ ] 2.4 Localize durations from bundled data; verify plural rules in at least `en`, `es`, `fr`, `ru`, and `ar`, an unsupported locale, and unchanged default output.

## 3. Paths and files (wave 1, `lib/files`)

- [ ] 3.1 Add `stem`, `extension`, `with_name`, `with_stem`, `with_extension`, and `PathStyle`; verify hidden files, compound extensions, roots, trailing separators, and Windows paths on another target.
- [ ] 3.2 Add `Path.same_file`; verify hard links, symbolic links, absence, and denial of either path.
- [ ] 3.3 Add `File.copy`, `File.move`, and `File.remove`; verify existing destinations, self-copy through a link, interruption, cross-device moves, and both authorities.
- [ ] 3.4 Add the missing `_async` counterparts; verify sibling progress, cancellation before start, and equal results and authority.
- [ ] 3.5 Preserve native paths that are not Unicode through one codec; verify iteration, opening, watching, exact authorization, escaped prompts, and round trips in a Linux container.

## 4. HTTP values (wave 1, `lib/http`)

- [ ] 4.1 Add URL component access, the builder, and `with_*`; verify encoding once per component, IPv6 hosts, default ports, rejected credentials, and round trips.
- [ ] 4.2 Add query-parameter access and named path parameters with typed reads; verify repetition, malformed encoding, limits, and conflicts between patterns.
- [ ] 4.3 Add `Cookie` and `CookieJar` with export and import; verify domain and path matching, public suffixes, tampered documents, bounds, and redaction.
- [ ] 4.4 Add client identity bound to exact origins; verify a mutual-TLS server over HTTP/1.1, HTTP/2, and HTTP/3, redirects, pool isolation, and invalid keys.

## 5. Networking (wave 2, `lib/net`)

- [ ] 5.1 Add the typed address values and `NetworkPrefix`; verify canonical text, IDNA, port bounds, host bits, and family separation.
- [ ] 5.2 Add typed DNS records and reverse lookup; verify every record type, absence, alias loops, oversized answers, cancellation, and denial against a local fixture resolver.
- [ ] 5.3 Add socket options and timeouts; verify each option on loopback, invalid values before any effect, and stream use after a read timeout.
- [ ] 5.4 Add scoped IPv6 connections; verify consent that names the interface, and rejection of an unapproved scope.

## 6. JSON (wave 2, `lib/json`)

- [ ] 6.1 Add `std.json::stream` with source and sink contracts and file implementations; verify arbitrary splits, limits, failures on either side, cancellation, and bounded memory.
- [ ] 6.2 Run the incremental reader and writer in the browser; verify parity in the browser behavior suite.

## 7. Streams and terminal (wave 2, `lib/terminal`)

- [ ] 7.1 Add asynchronous standard-stream operations; verify sibling progress, cancelled reads without loss, mixed reads, and order.
- [ ] 7.2 Add `std.terminal` capabilities and styles; verify color reduction, `NO_COLOR`, redirected output, and escaped content.
- [ ] 7.3 Add cursor, screen, raw mode, and key events; verify in a pseudo-terminal that every exit path restores the mode, including signals.
- [ ] 7.4 Add the progress display; verify known and unknown totals, redraw limits, interleaved lines, and redirected output.

## 8. Secrets (wave 2, `lib/secrets`)

- [ ] 8.1 Inventory every sink that can render a value, with its code location, and add a redaction test for each; verify that removing the redaction makes each test fail.
- [ ] 8.2 Correct every sink that fails, including debugger evaluation and JSON serialization; verify with nested, derived, captured, and thrown values.

## 9. Key and value compositions (wave 2, `lib/keys`)

- [ ] 9.1 Compute key admission recursively by capability and admit intersections and structural compositions; verify generated nested combinations in both engines and collector stress.
- [ ] 9.2 Close the remaining `Map` value layouts; verify each previously rejected layout, or a diagnostic that names the component.

## 10. Windows (wave 3, `lib/windows`)

- [ ] 10.1 Implement locks, watchers, temporary resources, and no-replace moves on Windows; verify that the runtime and its tests type-check for `x86_64-pc-windows-msvc`.
- [ ] 10.2 Run the filesystem, path, and terminal suites on Windows; verify a passing run, once the owner authorizes one.

## 11. Consolidation and publication

- [ ] 11.1 Exercise every library from a program written only against its handbook chapter; verify that each documented operation exists and behaves as described.
- [ ] 11.2 Reconcile the standard-library specification, handbook, index, feature catalog, limitations, and roadmap with delivered behavior; verify that each changed row names a passing test.
- [ ] 11.3 Run the full local verification with CI's environment and the filesystem suite in a Linux container; verify that all pass.
- [ ] 11.4 Commit the documentation, run `./scripts/sync-website-content.sh` with a reviewed `--audit-date`, review the `zirk-lang-site` diff, and validate both repositories; verify that both revisions are recorded.
- [ ] 11.5 Remove the worktrees, branches, and build artifacts of this change; verify with `git worktree list` and `./scripts/artifacts.py status`.
