Every implementation task includes a regression test that fails without the change. Commands run through `./scripts/artifacts.py run -- …`.

## 1. Consent and native code

- [x] 1.1 Key every saved scope by requester across `permission_grant`, the runtime, and the CLI approval store, with old-shape approvals granting nothing; verify with runtime tests for application versus dependency and dependency versus dependency, and a CLI test that loads an old record.
- [x] 1.2 Add `native.call` to the capability vocabulary, manifest parser, IDE data, and `requires` diagnostics; verify that a package with `extern` and no declaration fails to compile with a snapshot of the diagnostic.
- [x] 1.3 Check consent before a dependency's native call, including calls through callable values, closures, generics, and re-exports, and raise `PermissionDeniedError` on denial; verify with end-to-end tests that the native function never runs.
- [x] 1.4 Report native declarations in `permissions inspect` and `permissions diff`; verify with CLI tests for an added and a removed declaration.
- [x] 1.5 Escape control, separator, and bidirectional characters in prompts, warnings, history, and inspection; verify with tests that feed line breaks and terminal escapes in each field.
- [x] 1.6 Require the native capability and consent before a package's `unsafe` memory operations, and refuse them in precompiled packages; verify undeclared, denied, and approved cases.
- [x] 1.7 Verify requester attribution for decorator-generated code, trait defaults, and inherited field initializers that come from a dependency; correct any that run as the application.

## 2. Source text safety

- [x] 2.1 Reject bidirectional controls in source outside escapes, in the lexer and the formatter; verify with lexer tests for comments, strings, characters, and regular expressions.
- [x] 2.2 Warn on mixed-script identifiers and confusable names in one scope; verify with positive tests and a negative test for single-script identifiers.

## 3. Supply chain and editor

- [x] 3.1 Update `serde_json` and `url`, and move signature verification to a corrected `curve25519-dalek` line; verify with `cargo audit` and the package-signature suites.
- [x] 3.2 Add `cargo deny check advisories` to CI and `check-local.sh`; verify that it passes and that a known-vulnerable version makes it fail.
- [x] 3.3 Pin actions to commits, verify the digest of downloaded archives, and declare minimal permissions; verify that every `uses:` has a commit and that the workflows parse.
- [x] 3.4 Prefer the installed compiler in the VS Code extension, confirm workspace compilers per path, and give executable settings machine scope; verify with extension unit tests.
- [x] 3.5 Establish which LLVM and Rust releases carry the relevant code-generation fix and are available on all platforms, then move the pins or record the exposure in an ADR; verify with the full local suite or the accepted ADR.

## 4. HTTP serving and stack limits

- [x] 4.1 Serve connections concurrently within `HTTPServerOptions` limits, isolate connection failures, and shorten the header deadline; verify with end-to-end tests for an idle peer, a malformed request to a bounded server, and a limit of one.
- [x] 4.2 Report stack exhaustion as a Zirk failure on root, task, and worker stacks; verify with end-to-end recursion tests.
- [x] 4.3 Fit the JSON depth limit to the smallest task stack in debug and release runtimes; verify at the limit and one level beyond it.
- [x] 4.4 Exercise HTTP/2 and HTTP/3 serving with reset floods, oversized headers, and slow peers; verify that limits hold and record the results.
- [x] 4.5 Bound the remaining waits of served connections: one-shot WebSocket upgrades and their data pumps, the first request after a multiplexed TLS handshake, and an idle event-stream producer whose peer does not read; verify each with a hostile peer.
- [x] 4.6 Reduce the cost of the stack check by raising the error in one runtime call instead of in every function; verify `fib(38)` and the collector root count of a function without managed values.

## 5. Collector and generated code

- [x] 5.1 Recompute the collection threshold from live memory; verify with a collection-count test and the 40,000-object program.
- [x] 5.2 Move temporary allocas to the entry block and initialize key and aggregate slots fully; verify one million `Map` operations in the root task and in a concurrent task.
- [x] 5.3 Add `--release` with the O2 pipeline; verify that the whole corpus matches in both modes, including `union_collection_keys` and `map_aggregate_values`.
- [x] 5.4 Register roots only for live managed values and read cancellation and pending exceptions directly; verify with the collector stress suites, cancellation tests, and a before-and-after `fib(38)` measurement.
- [x] 5.5 Establish why some compiled programs grow without bound when every allocation collects, correct it, and end programs left behind by an interrupted test harness; verify that the regular-expression and JSON corpus programs stay within a fixed memory limit in that mode.
- [x] 5.6 Make the roots of an unfinished deep clone, and the elements returned by draining a channel, visible to a collection started by another thread; verify with concurrent clones and drains while every allocation collects.
- [x] 5.7 Measure what function calls, array reads, integer and text maps, and object allocation spend in the runtime, and generate direct code for the paths that dominate; verify each with a before-and-after measurement in release mode and with the whole corpus in both modes.
- [x] 5.8 Find the wait of about 14 ms in a program that only prints one line, and remove it; verify wall time against CPU time.
- [x] 5.9 Poll for collections by reading a flag in generated code, keep array base and length in registers across a loop, and remove bounds checks that the loop condition proves; verify that a collection still stops every loop and that overflow, index, and NaN errors are unchanged.
- [x] 5.10 Store integer and text keys of maps and sets once and inline, with one probe and no allocation for each lookup; verify insertion order, key equality, and peak memory.
- [x] 5.11 Share text literals until they are modified, and concatenate with one copy; verify that changing a text by index never changes a literal.
- [x] 5.12 Allocate and sweep by blocks of one size, without a global table entry or lock for each object; verify the collector stress suites, finalizers, weak references, and allocation from several threads.
- [x] 5.13 Compare release builds with C++, Rust, Java, Bun, Node, and Python on the eight benchmark programs after each of these tasks, and record time and peak memory; for each program that is not faster than the fastest of them, record where the remaining time goes and what would remove it.

## 6. Compiler scalability

- [x] 6.1 Restore flow state when leaving a function; verify with a scaling test over 1,000 and 2,000 functions.
- [x] 6.2 Replace complete dominator sets with immediate dominators in safepoint insertion; verify that safepoints are identical over the corpus and that 400 and 800 branches scale as specified.

## 7. Text and output

- [x] 7.1 Give ASCII strings constant-time `length` and indexing; verify equality with grapheme access over mixed text, including `\r\n`, and scaling.
- [x] 7.2 Block-buffer output that is not a terminal and flush at every specified point; verify order and delivery on exit, failure, and input.

## 8. Compiler defects and examples

- [x] 8.1 Fix inferred bindings of `Concurrent.of` terminals; verify `first` and its siblings without annotations.
- [x] 8.2 Compile tuple patterns in native and interpreted execution with exhaustiveness; verify nested, literal, wildcard, and enum-payload cases.
- [x] 8.3 Repair the demos and examples, including the old permission manifests; verify that each prints what it demonstrates.
- [x] 8.4 Run demos and examples in the test suite against recorded output; verify that removing a `main();` call fails the suite.
- [ ] 8.5 Reproduce and correct member access on a narrowed nullable scalar, returning a closure that captures variables, and block match arms that end in a discarded call; verify each in native and interpreted execution.
- [x] 8.6 Keep declarations a program did not import from colliding with its own: a program class named like an unimported library class must compile, and the library must keep using its own class; verify with `HTTPHeaders` beside `std.http` and `Clock` beside `std.time`, for classes, enums, contracts, aliases, and functions, in native and interpreted execution.
- [x] 8.7 Correct reading a nullable member after an early `return` narrows its object, which stores `String?` into a `String`; verify both `if x == null { return; }` and `if x != null { ... }`, and the use of a variable narrowed by `if x != null` in returns, initializers, and arguments.
- [x] 8.8 Make the runtime-symbol list test cover every symbol lowering can emit, including names built with `format!` and submodules, by comparing the list with the functions the runtime exports; verify that removing an entry fails it.
- [x] 8.9 Replace the compiler crashes on calling a method on a `Job`, on `match` over a `Result` in a trait default or field initializer, and on a field initializer inherited from a dependency; verify each compiles or reports a source diagnostic.
- [x] 8.10 Honor `?` on built-in generic types such as `List<Int32>?` and `Tuple<..>?` instead of dropping it; verify assignment, narrowing, and rejection of unhandled null.
- [x] 8.11 Accept `Int64` literal patterns beyond the `Int32` range and bare literals inside variant payloads, reject adjacent string literals in an expression, and stop the cascading E0415 after a wrong-arity tuple pattern; verify each with a check test.
- [ ] 8.12 Reconcile the `#override to_string` diagnostics for `Printable` classes and the printing of `Dynamic` values with the string-rendering specification.
- [ ] 8.13 Verify the demo 60 consumer with a locally published, signed package.
- [x] 8.14 Compile a `Void` static method called as a statement, in functions, loops, and `match` arms; verify native and interpreted runs.
- [x] 8.15 Unwrap the receiver when `?.` reads a property of a runtime type, for every temporal type and for null and non-null values; verify the result and that no program passes a nullable value where the runtime expects the bare one.
- [x] 8.16 Recognize the library contracts `JSONCodec`, `EnvironmentParsable`, and `Stringifiable` by package identity instead of by name, and isolate clashing names in precompiled packages; verify a program that declares its own contract with each name.
- [x] 8.17 Compile `==` and `!=` on enums that have variants with data, structural records, and tuples, comparing contents as derived equality does, and report types without the equality capability in the checker, also through a type parameter; verify native and interpreted runs, including the programs that today end with a segmentation fault. Collection equality arrives with `complete-standard-libraries`.
- [x] 8.18 Report `import { println } from std.io;` at the import, naming the module that declares it (`std.io::stdout`), instead of a call-site E0401 whose help repeats the failing call; verify the suggested import compiles.
- [x] 8.19 Invalidate narrowing around a loop back-edge in the checker, compile `is` on a nullable value that was not checked against null, and compile a union field narrowed by `is`; verify each natively and interpreted.
- [ ] 8.20 Accept `?.` with every method of a runtime type, and emit static methods of generic classes that depend on the type parameter; verify both.
- [ ] 8.21 Give every accepted `println`, interpolation, and `to_string` argument a text form, covering `Object` and unions natively and interpreted, or reject it in the checker consistently; show generic classes by their source name instead of an internal one such as `Box$0`.
- [x] 8.22 Make `JSON.stringify` of a class instance write its fields in the interpreter as it does natively; verify nested, nullable, and inherited fields.
- [x] 8.23 Register the bundled standard sources in the debugger, so that it launches programs importing any standard module; verify with `std.environment`.
- [x] 8.24 Keep every value that is still needed when a later operand, argument, or resource close opens a new block, by deciding it from the blocks actually opened instead of predicting it from the expression; verify binary operators, calls, channel sends, collection literals, and `match ... with` whose later part can throw.
- [x] 8.25 Compile a multiple assignment whose targets include an index into a list, map, or field; verify evaluation order natively and interpreted.
- [x] 8.26 Honor an explicit nullable type argument when the argument is not nullable, and compile a generic class that names its own instantiation in a member signature; verify both.
- [ ] 8.27 Give tuple and string literals the type their context expects when it is a union or a literal union; verify collection methods, arguments, returns, and rejection of values outside the union.
- [x] 8.28 Run every top-level statement of the entry file in the interpreter in source order, with or without a function named `main`; verify against native output.
- [x] 8.29 Convert floating-point values with `String(...)`, also into a typed local and interpolated; verify natively and interpreted. List slices and sorting of strings arrive with `complete-standard-libraries`.
- [x] 8.30 Raise a catchable `IndexOutOfBoundsError` for direct indexing of strings, arrays, and lists, as the collections specification requires, instead of ending the program; verify the uncaught report too.
- [ ] 8.31 Describe tuple element access in the grammar summary as the language accepts it; verify with a compiled example.
- [x] 8.32 Print the result of a generic function through an imported `println` as through `stdout.println`; verify with inferred and explicit type arguments, and with the result stored first in a typed variable.
- [ ] 8.33 Compile a list literal of function values in a typed context and a generic call through a `share mod` alias; verify both natively and interpreted.
- [ ] 8.34 Accept `Ok()` for `Result<Void, E>`, as the tutorials and the decorator semantics write it; verify construction and matching natively and interpreted.
- [x] 8.35 Treat a value narrowed to a literal as its base type when it is printed, combined, converted, passed, or used as a receiver; verify integers, strings, and booleans natively and interpreted, and that exhaustiveness still uses the literal.
- [ ] 8.36 Read `a < b` followed by a later `c > (d)` as two comparisons and not as type arguments; verify together with explicit type arguments on calls.
- [x] 8.37 Reverse an empty list or array without failing; verify natively and interpreted.
- [ ] 8.38 Report a diagnostic, instead of a checker panic, for a method called on a value of an intersection that cannot be compiled.
- [ ] 8.39 Let the checker record how each union reduces and lowering read that decision, as intersections do, so that both agree on classes that implement a contract; verify natively and interpreted.
- [ ] 8.40 Dispatch `==` through an overridden `_equals` by the runtime class of the left operand, also inside records, tuples, enums and collections; verify natively and interpreted.
- [ ] 8.41 Carry the bound of a type parameter into the generic calls made with it, so that `build<T>()` accepts a `T` with the same constraint; decide from the specification whether a constructor may assign its own `inmut::strict` field, and make code and text agree.
- [x] 8.42 Compile a `Never` value returned where another type is declared, and a literal union returned as its base type, instead of producing invalid IR; verify natively and interpreted.
- [x] 8.43 Resolve an import alias as a type, and accept `null` as the default of a nullable collection parameter; verify natively and interpreted.
- [x] 8.44 Accept `#override to_string()` in a program that does not import `std.io`.
- [x] 8.45 Interpolate an enum whose data is a record, a tuple or a collection without a compiler panic: print it or report a diagnostic, the same in both engines.
- [x] 8.46 Compare the elements of a collection of unions natively in `contains` and `remove`, with the result of the interpreter.
- [x] 8.47 Keep the literal type of an unannotated `inmut` binding initialized from a value of a literal type or union, as the language server and IDE tests expect.
- [x] 8.48 Accept a method that declares `throws` with a user exception and throws it, as a free function does.
- [x] 8.49 Report the missing methods of a class that implements `Throwable`, or inherit defaults if the specification gives them, without a compiler panic.
- [x] 8.50 Warn when the entry program declares `main` and never calls it.
- [x] 8.51 Widen a union, or a nullable value, into a union that contains its members; verify natively and interpreted.
- [x] 8.52 Compile unions whose members are tuples, intersections or generic enums, and collections of them.
- [x] 8.53 Build a `Set<T>` or `Map<K, V>` inside a generic function, checking that the element hashes where the function is used.
- [x] 8.54 Compile an enum of 1,000 variants, its equality and a `match` over it in seconds, in debug and release builds.
- [x] 8.55 Print and interpolate a union by its current member, with a diagnostic when a member has no text.
- [x] 8.56 Infer a binding's type from a call that returns `Result<Void, E>`, without projecting it to a nullable value.
- [ ] 8.57 Make the diagnostics for a `Job` read inside and after its `concurrent` block agree: following the help of E0469 must not lead to E0471.
- [x] 8.58 Keep closing parentheses, type arguments, and comments when `zirk format` breaks a long call, and refuse to write a result whose tokens differ from the source.
- [x] 8.59 Accept `null` from a function that declares a nullable collection such as `List<Int32>?`.
- [ ] 8.60 Infer the parameter types of a lambda from the callable type its context expects, as the specification allows.
- [ ] 8.61 Accept `Array`, `List`, `Range`, and `Iterator` values where `Iterable<T>` is expected.
- [ ] 8.62 Reject an array of one fixed length where another fixed length is declared.
- [x] 8.63 Report out-of-range bounds of a string slice as the collections specification requires, together with 8.30.
- [ ] 8.64 Put a space between a binary operator and a parenthesis in `zirk format`, and reformat the corpus and the documentation once the other branches are merged.
- [x] 8.65 Print a class that refers to itself without exhausting the compiler's stack; end the text at a value already being printed.
- [ ] 8.66 Accept a `Set<T>` or `Map<K, V>` field in a generic class, with the requirement checked where the class is used.
- [x] 8.67 Trace the member a union holds wherever a value is stored, including channels, and copy it in a deep clone; verify while every allocation collects.
- [x] 8.68 Report printing a list or tuple that holds a record typed by a contract, as printing the record directly already does, instead of failing during code generation.
- [ ] 8.69 Accept `as` to a contract the value implements, so the advice given for an ambiguous union member works; until then the diagnostic must suggest a typed variable.
- [x] 8.70 Read and write a union field after `is` narrows it, as a narrowed local already allows.
- [x] 8.71 Report an unknown member on a `spawn` binding instead of failing inside the checker.
- [x] 8.72 Read a union held by a `Mutex` inside `with`: return it, test it with `is`, and call functions that allocate.
- [x] 8.73 Fix a generic method called through a contract. The call passes fewer arguments than the implementation takes: a default build prints wrong values without an error, and `--release` is refused by the LLVM verifier (demo 42). Run the LLVM verifier in every build, not only in optimized ones, and run every corpus program and demo with `--release` as part of the tests.
- [ ] 8.74 Make an artifact built against a path dependency usable: its manifest keeps a relative path that a consumer cannot resolve, and the consumer cannot declare that package from another source. Say so when the artifact is created, or carry what the consumer needs.
- [x] 8.75 Keep `inmut::strict` guarantees through function parameters, loop elements, and aliases of `inmut` bindings, for every reference type, by recording in each function's effect summary which parameters it modifies.
- [x] 8.76 Treat captures of `parallel` regions, `.parallel` callbacks, and `Thread.run` as `inmut::strict` inside, without a declaration, for every reference type; avoid a silent copy proportional to the size, and measure each type before enabling it.
- [x] 8.77 Make collection `clone()` match the documented independent logical copy.
- [x] 8.78 Check and build the project's entry when `zirk check` and `zirk build` are given no source file, as `zirk run` does.
- [x] 8.79 Compile methods with type parameters of their own in generic classes, and default methods of generic traits, once per instantiation.
- [ ] 8.80 Make a collection operation throw what its callback declares, at the call that receives the callback; verify every operation that takes a function, in both engines.
- [ ] 8.81 Give the same binary for the same source: walk no unordered table while lowering; verify by compiling several programs three times.
- [ ] 8.82 Start the debugger at the entry file's top-level statements, with their locals.
- [ ] 8.83 Keep the cost of a concurrent task independent of how many are alive; verify 100,000 tasks in batches of 1,000.
- [ ] 8.84 Ship the standard library with the compiler, so that it runs from any folder without its sources, and report the commit and its date in `--version`; verify an installation in another path.

## 9. Testing tools

- [x] 9.1 Deliver `std.testing` assertions and expectations; verify with end-to-end tests of success and failure reports.
- [x] 9.2 Deliver `zirk test` with discovery, isolation, selection, seeds, jobs, timeouts, and human, JSON, and JUnit reports; verify with fixture projects that pass, fail, crash, and time out.
- [x] 9.3 Deliver suites, hooks, fixtures, cases, and snapshots; verify lifecycle order, compile-time diagnostics, and that snapshots change only with the explicit flag.
- [x] 9.4 Deliver `@bench` and `zirk bench`; verify the JSON report and that benchmark bodies are not optimized away.

## 10. Project commands

- [x] 10.1 Deliver `zirk new`; verify that the generated project runs and passes its test.
- [x] 10.2 Deliver `zirk add` and `zirk remove`; verify content preservation and atomic failure.
- [x] 10.3 Deliver `zirk lint` with an initial rule set, suppression, and JSON output; verify each rule with positive and negative fixtures.
- [x] 10.4 Deliver `zirk doc`; verify output for a sample package and escaping of source text.

## 11. Standard library

- [x] 11.1 Deliver `RwLock`, `Semaphore`, `Barrier`, and `Once`, importable with `Mutex` and `Atomic` from `std.sync`; verify every scenario of the `synchronization` specification from Zirk source.
- [x] 11.2 Deliver `std.system`; verify properties, exit, and shutdown signals.
- [x] 11.3 Deliver `std.process` with exact consent; verify arguments, capture limits, timeout, cancellation, reaping, and denial.
- [ ] 11.4 Deliver `std.crypto`; verify official vectors, tampering, redaction, and unavailable algorithms.
- [ ] 11.5 Complete `std.reflect` type identity; verify generic arguments and relationships in both engines.

## 12. Generators and pipe

- [ ] 12.1 Deliver `|>` in the parser, checker, formatter, and engines; verify precedence, single evaluation, and named arguments.
- [ ] 12.2 Deliver `fn gen` and `yield` natively and in the interpreter; verify laziness, preserved locals, abandonment, exceptions, and collector stress.

## 13. Partial areas

- [ ] 13.1 Add range formatting to the formatter and LSP; verify that text outside the range is unchanged.
- [ ] 13.2 Support decorators on generic constructors and generic contract methods; verify with the wrapper parity suite.

## 14. Consolidation and publication

- [x] 14.1 Archive the seven superseded decorator changes with a note that points here; verify with `openspec list`.
- [ ] 14.2 Reconcile the handbook, feature catalog, limitations, roadmap, release notes, and decisions with the delivered behavior; verify that each changed row names a passing test.
- [ ] 14.3 Run the full local verification with CI's environment, including format, Clippy, license and advisory checks, and the HTTP/3 script; verify that all pass.
- [ ] 14.4 Commit the documentation, run `./scripts/sync-website-content.sh` with a reviewed `--audit-date`, review the `zirk-lang-site` diff, and validate both repositories; verify that both revisions are recorded.
- [ ] 14.5 Remove worktrees, branches, and build artifacts of this change; verify with `git worktree list` and `./scripts/artifacts.py status`.

## 15. Browser playground

Runs before 14.2.

- [x] 15.1 Run the entry file's top-level statements in the browser runtime; verify against native output.
- [ ] 15.2 Return the cause, the help, and the whole span of each diagnostic.
- [ ] 15.3 Expose completion and hover from the shared language service.
- [ ] 15.4 Run `concurrent` in the browser runtime, or stop with a message that says what is missing.
- [ ] 15.5 Build and verify the browser package of the release.
