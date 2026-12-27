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

**D4. Admission of keys is by capability, not by shape.** A key or element is accepted when all its components have canonical equality, hashing, storage, and tracing, computed recursively. Intersections are admitted when every member is admitted, and use the merged structural layout. Resources, callables, and `Dynamic` stay rejected with a diagnostic that names the component.

**D5. Paths that are not Unicode travel in a tagged spelling.** A path cannot contain NUL on any target, so a value that starts with NUL marks an encoded native spelling. Only the runtime's path codec creates and decodes it, and all lexical operations, permission checks, and host calls go through that codec. `as_string()` returns a lossy display form for such a path, `to_text()` returns `null`, and `native_bytes()` round-trips. Alternative considered: storing bytes next to the string; every filesystem binding would need a second parameter.

**D6. `same_file` compares identity of open objects** (device and inode, or Windows volume and file index), after metadata authorization of both paths. It never compares spellings.

**D7. Terminal control is a separate package, `std.terminal`.** `std.io` stays free of control sequences. Output styles degrade to plain text when the destination is not a terminal or `NO_COLOR` is set. Raw mode is a `Resource`, so the previous mode is restored on every exit path, including cancellation, a thrown error, and a termination signal.

**D8. Clocks are values that implement one contract.** `Clock.system` yields `Instant`. `Clock.monotonic` yields `MonotonicInstant`, a distinct type that only supports differences and ordering, so wall and elapsed time cannot be mixed. `ManualClock` advances only on request. Current-value constructors accept an optional clock and default to the system clock.

**D9. `Period` arithmetic applies years and months, clamps to the last valid day, then applies weeks and days.** `Date ± Period` is a `Date` and `DateTime ± Period` is a `DateTime`. Out-of-range results raise the same error as existing `Date` arithmetic. This reuses the calendar routine behind `TimeShift`.

**D10. Localized durations use the CLDR data line already bundled.** Unit names cover the locales that civil formatting supports, and an unsupported locale returns the same typed `LocaleError`. `humanize` keeps its default English output.

**D11. JSON file adapters live in a second module, `std.json::stream`.** `std.json::json` must not import `std.fs`. The module defines small source and sink contracts, provides file implementations, and reuses the bounded reader and writer. HTTP bodies and sockets adapt by implementing the contract.

**D12. DNS record queries are authorized as the exact resource `dns://<name>` under `network.connect`.** They use the system's configured resolvers through a maintained resolver library, with the bounds and cancellation that `DNS.resolve` has. No new capability is introduced. A record never grants authority to connect to the hosts it names.

**D13. A scoped IPv6 address is its own type.** `IPAddress` keeps rejecting zone suffixes. `ScopedIPv6Address` carries the interface, and its origin includes the scope, so consent names the interface. A candidate with an unapproved scope is still rejected.

**D14. Cookies persist only when the caller asks.** `CookieJar` is a value the caller owns and attaches to a client. It exports and imports a bounded document; writing it to a file is the caller's call through `std.fs`. Session cookies are excluded from export unless requested. Rendering a jar or cookie redacts values.

**D15. HTTP client identity reuses the `std.net::tls` identity path**, takes the private key once at client creation, and is sent only to origins listed with it.

**D16. Work order and ownership.** Four agents at most, each in its own worktree on a `lib/<topic>` branch, building with four jobs. Wave 1: collections, time, filesystem and path, HTTP values. Wave 2, after the permission work of the other change is integrated: DNS, sockets, JSON, streams and terminal, secrets, key compositions. Wave 3: Windows, documentation, full verification. Every branch is reviewed before it is merged into `lib/integration`.

## Risks / Trade-offs

- [Two changes edit the checker, lowering, and emitter] → merge the other integration branch into `lib/integration` before each wave and after each notice; do not reformat or move existing code.
- [Adapter names could shadow user methods] → the declaring class wins, covered by a test.
- [Per-type instantiation of adapters slows compilation] → only used adapters are instantiated; measure a program that uses none.
- [Tagged path spelling leaks to output] → one codec, and tests on every rendering boundary.
- [Raw mode survives a crash] → restore on signal and at process exit; a forced kill cannot be handled and is documented.
- [Windows code is written without a Windows machine] → type-check for the Windows target, keep those tasks open, and report them as unverified until a Windows run passes.
- [A resolver dependency adds code] → disable default features and measure binary size.

## Migration Plan

1. Merge each reviewed branch into `lib/integration`, then into the other change's integration branch when both are ready. Nothing is pushed without the owner's authorization.
2. Rollback is per merge commit; every addition is new surface.
3. Documentation and status change last, from passing tests, followed by the website synchronization.
