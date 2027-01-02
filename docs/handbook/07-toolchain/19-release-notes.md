# Release Notes

## Unreleased

### Changes existing programs may notice

Errors and nullability:

- A collection operation such as `map`, `filter`, or `sort_by` throws what the
  function it is given can throw. Handle or declare it at that call.
- An implementation throws only what its contract method declares.
- A class that implements `Throwable` or extends `RuntimeError` defines
  `message`, `code`, `cause`, and `stack_trace`.
- Nullable built-in values are checked for `null` before use, and a narrowing
  that a loop turn, a handler, or `finally` can undo no longer holds there.
- An index, slice, or insertion out of range is a catchable error. A slice with
  a step of zero raises `InvalidStepError`.
- An uncaught error names its class and message.
- `"{text}"` is a new text, as every other interpolation is: a change to it does
  not reach `text`.

Classes and collections:

- `clone()` on a collection is deep. A class can be cloned only when all its
  subclasses can, and `clone()` returns its own type.
- The default text and JSON of a class show only its public fields, and a cycle
  prints `<cycle>`.
- `sum()` raises `ArithmeticOverflowError` when a total does not fit the element
  type, where it gave a wrapped number. `.parallel.sum()` raises it when the final
  total does not fit.
- Sorts are stable and work on a copy, so a comparison that throws leaves the
  collection as it was.
- Adjacent string literals are rejected; join them with `+`.
- Addresses, ports, paths, DNS records, and the errors of the library print their
  own text, such as `10.0.0.1`, where they printed only a class name.
- A write to a static field, or a change to a collection held in one, is an
  error: the field held no state, so the write was lost.
- A default value cannot name a parameter of its own callable.
- A default value uses the names of the place that declares it, whatever the
  caller has under the same name.
- An operator method is chosen by the class of the left object, as every other
  method is.
- Closures that capture different values can share a local, a field, a collection,
  or a return type. One that captures a value that cannot be cloned cannot.
- A generic function, method, or trait default forwards its type arguments to any
  other. A cycle of calls that enlarges them at each step is an error.
- A local class cannot use the locals of the function around it; pass them to its
  constructor.
- `make().text` runs `make()` once, as does `make().count += 1` and
  `list[next()] += 1` with each part of the place. They ran twice.
- A value of a contract, or of a type parameter bound to one, gives access to the
  members the contract inherits.
- A concrete class that extends an abstract class implements all its abstract
  methods. Missing ones were only found when implementing, and crashed the
  compiler when extending.
- A class without a constructor keeps the values that its base constructor gives
  the inherited fields; they were reset to their defaults. The base constructor
  runs after the defaults of the subclass, also when it is further up.
- A constructor cannot call a method, a base constructor, or a function that
  reads a field of an object type before that field has a value.

Resources:

- A resource that `match ... with` closes cannot leave its arm: returning it,
  giving it as the value of the `match`, or storing it where it lasts longer is
  an error (`E0464`). Return what you read, or use `transfer`.
- A resource that nothing closes is a warning (`W0499`), and its block closes it
  on every way out. A failure of that close is written to standard error.
- A resource that `match ... with` cannot close is not silent any more. The
  failure is raised, as `resource.close();` raises it. When an exception is
  already leaving, that one carries it in `suppressed()`. A group gives it to
  its `error` arm, when it has one and the body reached its end.

Modules:

- An import of a name that the other file does not declare or does not `share` is
  an error even when the name is not used.

Concurrency:

- What a `parallel` region, a `.parallel` operation, `Parallel.each`, or
  `Thread.run` captures is immutable inside it. Plain lists and texts need no
  annotation: only a write that another task could observe is an error.
- The functions, methods, and callbacks that a `parallel` region, a `.parallel`
  operation, `Parallel.each`, or `Thread.run` calls follow the rules of code
  written there. Channel operations, waits, and `spawn` need a task.
- `parallel` and `concurrent` are accepted as file-level statements.
- `Mutex` and `RwLock` may cross `spawn`, not `Thread.run` or `parallel`.
- `Timer.after` and `Timer.every`, like `spawn`, are written inside a
  `concurrent` block or in the top-level statements of the entry file.
- What a task throws is caught in a `try` around its `concurrent` block, or
  declared with `throws`. Each `construct` declares what the initializers of the
  fields throw, and the initializer of a static field throws nothing.
- An exception thrown by a statement of a `concurrent` block cancels its branches
  and waits for their cleanup before it leaves; `return`, `break` and `continue`
  wait for the branches.
- A program whose tasks can never be woken ends with status 70 and a line that
  says how many tasks wait and on what, instead of aborting.
- An error a service or a detached task does not handle is always reported, with
  its class and message. A service that returns while nothing is stopping it
  counts as failed.
- A handle that a `concurrent` block binds can be waited for or cancelled after
  the block. Waiting for it, or transferring a resource, in a loop turn that may
  run again is an error.

Fixed arrays:

- `T[n]` is a type that knows its length. A shorter array taken where `T[n]` is
  declared is copied into a new one of `n` elements, the rest holding the
  default of `T`; the compiler warns (`W0498`) where it can tell the lengths
  apart. A longer one is an error: a diagnostic, or `IndexOutOfBoundsError`
  where the length is known only as the program runs.
- A fixed array that may be absent is written `T[n]?`.
- `Array<T>(n)` and `T[n]` without a value need an element type with a default.

Commands and permissions:

- A standalone script holds its own approvals, copying over an existing file
  asks for approval, and a permission nobody can be asked about, because standard
  error is redirected, is denied.
- A compiled program started without `zirk run` can be given a permission: `y`
  counts until that program ends and is not saved. Before, it was denied anyway.
- `zirk check`, `zirk-check`, and `zirk build` without a file use the entry of
  the project.
- `zirk build` and `zirk run` without a file name the program after the project,
  `build/<name>`, instead of `build/.zkinit`. The dots of the name become `_`.
- `zirk openapi` writes the version of the project.
- `zirk generate`, the `generators` section of `.zkinit`, and the `component`
  metadata schema with its HTML templates are gone. To write source files from
  other files, run your own program before the build.
- The `persistence` metadata schema, with the row classes and adapters it
  generated, is gone. A library or framework maps its own entities.
- `zirk migrate` is gone, and so is the older line-based form of `.zkinit` and
  `zirk.lock`.
- Everything after `--` in `zirk run file -- 90 4` goes to the program.
- Errors that shared a code have their own: `E0610` for a resource moved inside a
  loop, `E0611` for one moved by a function value that can run again, `E0612` for
  a value that cannot cross to another task, `E0613` for a wait inside
  `Concurrent.protect`, and `E0106` for too many diagnostics. `E0477`, `E0478`,
  `E0482`, `E0483`, and `E0101` keep their other meaning.
- A program whose `main` is declared and never called is reported as `W0467`.
- Importing `print` or `println` from `std.io` is reported at the import; import
  them from `std.io::stdout`.
- A second interrupt ends a program that is still shutting down.
- Programs for macOS on ARM need an M1 or later.
- `zirk package create` and `zirk publish` warn about a dependency named by a
  path, which does not travel with the package. `zirk install` refuses a package
  that names a directory it cannot reach.
- Every `.zpkg` made by an earlier version has to be created again with
  `zirk package create`. This version refuses the earlier ones and says so.

- In a `concurrent` block, a binding may use another one inside a `match`, an
  `if`, or a function; the compiler failed. Reading a binding early from there is
  now an error, as it was elsewhere.
- An `if` used as a value may give `null` in one branch.

### Added

- A decorator keeps values with `target.attach`, and its `program` block reads the
  ones of the whole program and writes code with `code { .. }`. A framework can
  make its routes or its injection without the compiler knowing it. The types
  are in `std.decorators`, which a program loads only when it is used.
- `zirk watch` runs a program and starts it again on every change (macOS and
  Linux). On macOS, an HTTP server receives the changes that only affect how it
  answers without starting again, and keeps what it holds in memory.
- An HTTP server answers the routes that take long on several processors, when the
  compiler proved that they do not depend on each other. `zirk info FILE --routes`
  tells which ones may.
- `std.process`, `std.sync`, `std.system`, `std.testing` with `zirk test` and
  `zirk bench`, and type identity in `std.reflect`.
- Printing a URL, an HTTP request, or a response leaves out its query values,
  user information, headers, and body.
- Lazy iterators and the full sequence, set, and map operations. An `Array`,
  `List`, `Range`, or `Iterator` is accepted where `Iterable<T>` is expected, and
  a generic class may hold `Array`, `List`, `Set`, and `Map` fields of its type
  parameters.
- The closure of `Mutex.with` and `RwLock.write` can modify a list, a map, or an
  object that the lock protects, and call the methods of its class. No part of it
  leaves the closure except as a `clone()`.
- `names ?? []` takes the type of `names`, as do `Map()` and other values with no
  type of their own.
- `ZonedDateTime` and `TimeZone` have a text:
  `2024-07-01T08:00:00-04:00[America/New_York]`.
- `native { prices: { sources: ["native/prices.c"]; } }` in `.zkinit` compiles and
  links C of the project on macOS and Linux, which needs Clang 16. `extern "C" fn`
  calls it. The program asks for each library when it starts, since C is not
  limited by the other permissions.
- `zirk publish` signs with a key made by `openssl genpkey -algorithm ed25519`,
  in PEM or DER and without a passphrase.
- The pipe operator: `value |> step(argument)`.
- `Ok()` builds and matches a `Result` whose success is `Void`.
- `value as Shape` takes a class value up to a contract it implements, and a
  contract value is accepted where a contract it implements is expected. An
  object literal typed as a contract must provide the inherited members too.
- A lambda may omit the types that its context gives:
  `list.map((x) => x * 2)`.
- The formatter and the language server format a range of a file.
- The formatter puts a space between an operator and a parenthesis, gives a
  one-line body its own lines when it does not fit, and never changes the text
  of a literal.
- `spawn` names a method where a member name is expected.
- An installable folder for macOS with the compiler and its library.
- The debugger starts at the first statement of the file.
- Building the same source twice writes the same object files.

### Performance

- A finished task gives its memory back at once: starting and joining tasks in
  large numbers takes a small fraction of the time and memory it took.
- With `--release`, a recursive sort of an `Array` of 32- or 64-bit numbers is
  about 20% faster when the values are in no order and few repeat.
- Loops over arrays and lists, integer arithmetic, and field access compile to
  much shorter machine code, with overflow and index checks in place.
- `zirk check` and `zirk build` check only the part that a program uses of
  `std.fs`, `std.http`, `std.json`, and `std.net`, instead of the whole module.
- A program with many routes or decorators is checked in much less time: the
  code of the decorators is verified once, and not once for each place they are
  in, and so is the code that the routes share.

### Type algebra and narrowing

- Added recursive n-ary unions and intersections, canonical singleton values,
  compile-time constant evaluation, generic aliases, structural shapes, flow
  narrowing, and erased generic type operators.
- Added semantic IDE queries for canonical types, singleton values, structural
  members, generic call substitutions, and flow-refined types.
- Added inline native tagged-union execution for tested scalar/string,
  temporal-singleton, and enum-constant cases. CLI parity fixtures cover
  `Int32 | String`, mixed String/numeric/Boolean singleton alternatives,
  nullable alternatives, enum singleton alternatives, and Duration/Date/
  Float/Decimal/Char singleton alternatives in both native and interpreter
  engines.
- Made type-relation and constant-evaluation limits deterministic and
  source-located. `E0482` reports bounded type computation failures.

The type system has broader semantic support than current runtime lowering.
Structural shape values, some nominal/scalar union combinations, cross-target
runtime ABI execution, complete interpreter parity, and GC stress at additional
specialized managed-container boundaries remain incomplete. The currently
covered GC boundaries include suspended tasks, channels, and caught exceptions.
See the [feature status](../../init/ZIRK_FEATURE_STATUS.md) and [current
limitations](../13-appendices/07-current-limitations.md) for the tested
boundaries.

---

**Previous:** [← Performance Goals](18-performance-goals.md) · **Next:** [Testing →](../08-testing/README.md)
