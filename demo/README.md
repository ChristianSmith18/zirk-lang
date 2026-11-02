# Zirk language demos

This directory contains numbered language examples, implemented capabilities,
and advanced topics whose availability may depend on the backend or remain
specified but unfinished. The `.zrk` files are derived from compiler-corpus
cases. Check the current state in
[`docs/init/ZIRK_FEATURE_STATUS.md`](../docs/init/ZIRK_FEATURE_STATUS.md)
before assuming a feature is available on every target.

## Run the demos

From the repository root, after building the compiler:

```sh
./target/debug/zirk check demo/01-tipos-y-conversiones.zrk
./target/debug/zirk run demo/01-tipos-y-conversiones.zrk
./target/debug/zirk run demo/29-proyecto-y-modulos/src/main.zrk
./target/debug/zirk check demo/30-environment/main.zrk
./target/debug/zirk check demo/31-net/main.zrk
./target/debug/zirk check demo/32-http-client/main.zrk
./target/debug/zirk check demo/33-http-server/main.zrk
./target/debug/zirk check demo/34-express-like/main.zrk
./target/debug/zirk check demo/35-file-io
./target/debug/zirk run demo/36-uniones-y-narrowing.zrk
./target/debug/zirk run demo/37-uniones-discriminadas.zrk
./target/debug/zirk run demo/38-intersecciones-y-constraints.zrk
./target/debug/zirk run demo/39-singletons-de-valores.zrk
./target/debug/zirk check demo/40-singletons-estructurales.zrk
./target/debug/zirk check demo/41-operadores-de-tipos.zrk
./target/debug/zirk run demo/42-uniones-estructurales-y-plantillas-abiertas.zrk
./target/debug/zirk run demo/43-claves-compuestas-map-set.zrk
./target/debug/zirk run demo/44-enums-genericos.zrk
./target/debug/zirk run demo/45-clone-enums.zrk
./target/debug/zirk run demo/46-json-codecs-generados.zrk
./target/debug/zirk run demo/47-json-streaming-sincrono.zrk
./target/debug/zirk run demo/48-tiempo-con-zonas.zrk
./target/debug/zirk run demo/49-timeshift-reloj-y-calendario.zrk
./target/debug/zirk run demo/50-decorador-clase.zrk
./target/debug/zirk run demo/51-decorador-atributo.zrk
./target/debug/zirk run demo/52-decorador-funcion.zrk
./target/debug/zirk run demo/53-decorador-metodo.zrk
./target/debug/zirk run demo/54-decorador-parametro.zrk
./target/debug/zirk run demo/55-decoradores-framework-repetibles.zrk
./target/debug/zirk run demo/56-decoradores-repetibles-runtime.zrk
./target/debug/zirk run demo/57-decorador-around-generico-variadico.zrk
./target/debug/zirk run demo/58-decoradores-repetibles-todas-las-capas.zrk
./target/debug/zirk run demo/59-decoradores-generacion-completa.zrk
./target/debug/zirk run demo/fixtures/54-parametro-numerico-matriz.zrk
./target/debug/zirk run demo/fixtures/59-parametro-lambda-validation.zrk
./target/debug/zirk check demo/fixtures/59-method-abstract-inspection.zrk
./target/debug/zirk run demo/fixtures/53-wrapper-throws.zrk
./demo/60-signed-decorator-package/run.sh
cargo test -p zirk-cli --test decorator_catalog
cargo test -p zirk-cli --lib https_yank_and_unyank_are_authorized_idempotent_and_preserve_signed_artifact
cargo test -p zirk-browser --test package_import
```

`check` validates the frontend. `run` compiles and executes on the current host.
Some samples use native concurrency or host capabilities described in the
feature catalog.

`demo/29-proyecto-y-modulos/src/domain/geometry.zrk` is an imported module, not
an independent program. Run its example from the `src/main.zrk` entrypoint.

Demos 30–33 are independent projects with their own `.zkinit` manifests. Their
permissions declare required access; they do not approve it. To run them, use
`./target/debug/zirk permissions approve demo/30-environment` (or the relevant
project) and confirm the displayed scope. For HTTP, start demo 33 before
running client demo 32 in another terminal. Demo 31 opens a real TCP connection
to `example.com:443` and needs network access. Demo 34 is a persistent server
on `127.0.0.1:8081`; approve it with
`./target/debug/zirk permissions approve demo/34-express-like`, run it with
`./target/debug/zirk run demo/34-express-like`, then try `GET /`, `GET /health`,
and `GET /users/42` from another terminal. Passing `main.zrk` directly omits
the project's permission context.

Demo 35 reads `input.txt` and writes `output.txt` inside its project directory.
Run it with `./target/debug/zirk run demo/35-file-io`; the first read and write
request separate consent for their exact paths. Accept with `y` to store that
consent outside the repository. The example generates `output.txt`.

Demos 36–39 cover unions, narrowing, discriminated object selection,
intersections, and singleton types for primitive, temporal, and enum values.
Demo 40 is intentionally type-check-only: the checker accepts singleton tuple
and object types, but the native backend cannot materialize them yet. Demo 41
collects generic type operators; its aliases are resolved at compile time and
checked with `check`. Demo 42 covers structural unions and open templates.

Demos 43–49 show advanced cases with host execution evidence in this checkout:
text snapshots in compound `Map`/`Set` keys and values, generic enum
construction, enum cloning, derived JSON codecs, synchronous incremental JSON
reading and writing, time-zone resolution, and the unified `TimeShift` type.
These examples demonstrate the named compositions; they do not replace the
full admission matrix or per-target evidence in the feature catalog.

## Example conventions

- Locals use `inmut` and inferred types when the initializer makes the intent
  clear. Use `mut` when a value is reassigned, definitely initialized later,
  or written through a place with value semantics. Mutating a referenced object
  through its API does not by itself require `mut`.
- Keep annotations when they establish a contract, numeric width, empty or
  ambiguous generic type, or retain a `Result<T, E>` for later variant checks.
- `as` expresses a checked cast between related types. Convert values with the
  documented constructor or method for the destination type.
- Consume a `Result` with `match` when the error matters. In value context it
  projects to `T?`; `??` supplies a fallback for any error. `Result` does not
  duplicate methods such as `unwrap` or lookup aliases such as `get_or_null`.

## Capability index

| File | Capability |
|---|---|
| [`01-tipos-y-conversiones.zrk`](01-tipos-y-conversiones.zrk) | Signed and unsigned integer families, explicit conversions, and bitwise operations. |
| [`02-nullabilidad-y-narrowing.zrk`](02-nullabilidad-y-narrowing.zrk) | Optional types, `null`, and type refinement in `match`. |
| [`03-control-de-flujo.zrk`](03-control-de-flujo.zrk) | Conditions, loops, and iteration exits or continuations. |
| [`04-rangos-y-slices.zrk`](04-rangos-y-slices.zrk) | Open and closed ranges, steps, and range iteration. |
| [`05-funciones-y-closures.zrk`](05-funciones-y-closures.zrk) | Function values, `Fn` types, lambdas, captures, and recursion. |
| [`06-arrays-y-listas.zrk`](06-arrays-y-listas.zrk) | Fixed-length sequences, mutable lists, indexing, and iteration. |
| [`07-mapas.zrk`](07-mapas.zrk) | Key-value collections with runtime-supported keys. |
| [`08-conjuntos.zrk`](08-conjuntos.zrk) | Unique-element collections and membership operations. |
| [`09-clases-y-objetos.zrk`](09-clases-y-objetos.zrk) | Constructors, fields, visibility, methods, and object identity. |
| [`10-enums-algebraicos.zrk`](10-enums-algebraicos.zrk) | Enum cases with and without payloads, exhaustive patterns, and destructuring. |
| [`11-tuplas.zrk`](11-tuplas.zrk) | Heterogeneous product values, access, and destructuring. |
| [`12-genericos-y-contratos.zrk`](12-genericos-y-contratos.zrk) | Generic contracts, implementations, dispatch, and iteration protocols. |
| [`13-resultados.zrk`](13-resultados.zrk) | `Result<T, E>` construction, consumption, and exhaustive matching. |
| [`14-excepciones.zrk`](14-excepciones.zrk) | `throws`, `throw`, `try`/`catch`/`finally`, and the `Throwable` hierarchy. |
| [`15-recursos.zrk`](15-recursos.zrk) | `Resource<E>` and `match with` automatic closing on every exit. |
| [`16-clonado-profundo.zrk`](16-clonado-profundo.zrk) | Dynamic objects, shallow copying, and reference identity. |
| [`17-punteros-unsafe.zrk`](17-punteros-unsafe.zrk) | Explicit `Pointer` access inside an `unsafe` block. |
| [`18-regex.zrk`](18-regex.zrk) | Regular-expression literals, search, groups, and replacement. |
| [`19-tiempo-civil.zrk`](19-tiempo-civil.zrk) | `Date`, `Time`, `DateTime`, and temporal-component validation. |
| [`20-duraciones.zrk`](20-duraciones.zrk) | Unit-bearing literals and `Duration` arithmetic. |
| [`21-canales-tipados.zrk`](21-canales-tipados.zrk) | Typed `Channel<T>` send/receive, capacity, and closing. |
| [`22-concurrencia-estructurada.zrk`](22-concurrencia-estructurada.zrk) | `concurrent` blocks, `spawn`, and structured scope-exit waits. |
| [`23-concurrent-each.zrk`](23-concurrent-each.zrk) | Bounded concurrent mapping with explicit limits and ordered results. |
| [`24-concurrent-first.zrk`](24-concurrent-first.zrk) | Completion-order selection with `Concurrent.of(...).first()`. |
| [`25-thread-run.zrk`](25-thread-run.zrk) | Managed native work with typed results and GC roots. |
| [`26-mutex-con-vista.zrk`](26-mutex-con-vista.zrk) | `Mutex<T>.with` and a protected borrowed view during the callback. |
| [`27-atomics.zrk`](27-atomics.zrk) | `Atomic<T>`, read-modify-write operations, and memory ordering. |
| [`28-parallel.zrk`](28-parallel.zrk) | CPU parallel regions that divide collection work. |
| [`29-proyecto-y-modulos/`](29-proyecto-y-modulos/) | `.zkinit` project, entrypoint, local `import`, and `share`. |
| [`30-environment/`](30-environment/) | `Env.get`, generic parsing, `Result` projection, fallbacks, and named permissions. |
| [`31-net/`](31-net/) | TCP client, peer inspection, and resource closing. |
| [`32-http-client/`](32-http-client/) | HTTP client `GET`/`QUERY`, status, and text body consumption. |
| [`33-http-server/`](33-http-server/) | Bounded HTTP server, router, `GET`/`QUERY` routes, and JSON responses. |
| [`34-express-like/`](34-express-like/) | Persistent HTTP server, logging middleware, `GET` routes, dynamic parameters, and JSON/text responses. |
| [`35-file-io/`](35-file-io/) | Bounded text reading and one-result writing with requirements and path consent. |
| [`36-uniones-y-narrowing.zrk`](36-uniones-y-narrowing.zrk) | Three-way union, literal aliases, `match` narrowing, exhaustiveness, and `satisfies`. |
| [`37-uniones-discriminadas.zrk`](37-uniones-discriminadas.zrk) | Contextual object selection by literal property and field narrowing. |
| [`38-intersecciones-y-constraints.zrk`](38-intersecciones-y-constraints.zrk) | Three-contract intersection and generics requiring each capability. |
| [`39-singletons-de-valores.zrk`](39-singletons-de-valores.zrk) | Numeric, text, character, boolean, duration, date, time, `DateTime`, and enum literals. |
| [`40-singletons-estructurales.zrk`](40-singletons-estructurales.zrk) | Exact compound singleton identity for tuples and structural objects; check only. |
| [`41-operadores-de-tipos.zrk`](41-operadores-de-tipos.zrk) | `keyof`, indexed access, conditional `infer`, mapped and template types, and standard utilities; check only. |
| [`42-uniones-estructurales-y-plantillas-abiertas.zrk`](42-uniones-estructurales-y-plantillas-abiertas.zrk) | Structural unions and intersections, narrowing, and open-template events. |
| [`43-claves-compuestas-map-set.zrk`](43-claves-compuestas-map-set.zrk) | Compound keys and elements with `String`/`Char` snapshots, source mutation, `null`, and set operations. |
| [`44-enums-genericos.zrk`](44-enums-genericos.zrk) | Two-parameter generic algebraic enum, variant construction, and exhaustive `match`. |
| [`45-clone-enums.zrk`](45-clone-enums.zrk) | `clone()` on an enum with variants and payloads. |
| [`46-json-codecs-generados.zrk`](46-json-codecs-generados.zrk) | Generated `JSONCodec<T>` for nested fields, lists, arrays, maps, sets, nullable values, and enums. |
| [`47-json-streaming-sincrono.zrk`](47-json-streaming-sincrono.zrk) | Public synchronous push/pull incremental reading, UTF-8 chunks, limits, and cancellation. |
| [`48-tiempo-con-zonas.zrk`](48-tiempo-con-zonas.zrk) | IANA zone resolution, DST overlaps/gaps, and instant-preserving conversion. |
| [`49-timeshift-reloj-y-calendario.zrk`](49-timeshift-reloj-y-calendario.zrk) | One `TimeShift` type with clock/calendar forms, DST policies, and application. |
| [`50-decorador-clase.zrk`](50-decorador-clase.zrk) | Class inspection, additive public field, and generated typed static descriptor. |
| [`51-decorador-atributo.zrk`](51-decorador-atributo.zrk) | Typed field inspection and generated non-empty string validation; the invalid fixture reports `InvalidArgumentError`. |
| [`52-decorador-funcion.zrk`](52-decorador-funcion.zrk) | Function `Before`/`Around`/`After` composition and one-shot result transformation. |
| [`53-decorador-metodo.zrk`](53-decorador-metodo.zrk) | `Before`/`After` wrappers on a concrete instance method. |
| [`54-decorador-parametro.zrk`](54-decorador-parametro.zrk) | Typed initialization-parameter inspection and validation; the invalid fixture demonstrates the minimum bound. |
| [`55-decoradores-framework-repetibles.zrk`](55-decoradores-framework-repetibles.zrk) | Repeatable middleware, ordering dependencies, pure helper, and typed static registry aggregation. |
| [`56-decoradores-repetibles-runtime.zrk`](56-decoradores-repetibles-runtime.zrk) | One typed runtime wrapper layer per repeatable application, with distinct values and observable order. |
| [`57-decorador-around-generico-variadico.zrk`](57-decorador-around-generico-variadico.zrk) | Generic and variadic `Around` for functions and methods, including constraints, defaults, labels, errors, and explicit spread. |
| [`58-decoradores-repetibles-todas-las-capas.zrk`](58-decoradores-repetibles-todas-las-capas.zrk) | Repeated `Before`, `After`, and checked `Catch` layers bind distinct application values in source order. |
| [`59-decoradores-generacion-completa.zrk`](59-decoradores-generacion-completa.zrk) | One class decorator generates a field, a typed instance method, a contract conformance, and a typed static descriptor. |
| [`60-signed-decorator-package/README.md`](60-signed-decorator-package/README.md) | Publishes a decorated `.zpkg` to an ephemeral signed local registry and runs a consumer after producer-source removal. |
| [`61-decorator-delivery/README.md`](61-decorator-delivery/README.md) | End-to-end command set for generated APIs, string/numeric validators, aggregate wrappers, signed HTTPS publication/yanking fixtures, and browser package imports. |
| [`fixtures/54-parametro-numerico-matriz.zrk`](fixtures/54-parametro-numerico-matriz.zrk) | Numeric bounds across built-in integer, binary-float, and Decimal families and executable parameter targets. |
| [`fixtures/59-parametro-lambda-validation.zrk`](fixtures/59-parametro-lambda-validation.zrk) | Minimum-bound validation on function, method, lambda, and initialization parameters, including caught failures. |
| [`fixtures/59-method-abstract-inspection.zrk`](fixtures/59-method-abstract-inspection.zrk) | Inspection-only behavior for an abstract method signature with no body. |
| [`fixtures/59-unsupported-decorator-target.zrk`](fixtures/59-unsupported-decorator-target.zrk) | Stable diagnostics for an unsupported `construct` target block and an enum application. |
| [`fixtures/59-parametro-lambda-tipo-invalido.zrk`](fixtures/59-parametro-lambda-tipo-invalido.zrk) | Checker rejection when an Int32 validator is applied to a String lambda parameter. |
| [`fixtures/59-parametro-metodo-tipo-invalido.zrk`](fixtures/59-parametro-metodo-tipo-invalido.zrk) | Checker rejection when an Int32 validator is applied to a String method parameter. |
| [`fixtures/59-parametro-funcion-tipo-invalido.zrk`](fixtures/59-parametro-funcion-tipo-invalido.zrk) | Checker rejection when an Int32 validator is applied to a String function parameter. |
| [`fixtures/59-metodo-around-argumento-invalido.zrk`](fixtures/59-metodo-around-argumento-invalido.zrk) | Checker rejection of an `Around(next)` method wrapper that passes a mismatched argument type. |
| [`fixtures/53-wrapper-throws.zrk`](fixtures/53-wrapper-throws.zrk) | `Catch(error)` recovers a declared error type and preserves a rethrown variant. |
| [`fixtures/56-generic-and-override-expansion.zrk`](fixtures/56-generic-and-override-expansion.zrk) | One-time generic class expansion and explicit decorator application on an override. |
| [`fixtures/57-expansion-en-rondas.zrk`](fixtures/57-expansion-en-rondas.zrk) | Explicit generated application processed in a later bounded expansion round. |
| [`fixtures/58-expansion-circular.zrk`](fixtures/58-expansion-circular.zrk) | Structural-cycle diagnostic for a recursively generated application. |

## Coverage and current limits

The examples cover bindings and scalar types, nullability, control flow,
ranges, functions and closures, collections, classes/enums/tuples, generics
and contracts, unions/intersections and narrowing, type operators, `Result`,
exceptions, resources, cloning, `unsafe` pointers, regex, civil and zoned time,
channels, native concurrency/parallelism, and the current views of
`std.environment`, `std.net`, and `std.http`. Acceptance by `zirk check` in
this checkout does not by itself prove runtime implementation or availability
on every target. Network demos require approved access, an available network,
and, for the HTTP client, the local server from demo 33. The feature catalog
lists backend-specific constraints.

Demos 50–54 inspect all five decorator targets and demonstrate generated
fields, typed static descriptors, parameter validation, and function/method
wrapper composition. Demo 59 covers generated fields, methods, contracts, and
descriptors together, while its parameter-validation fixture exercises all
documented parameter contexts. Demo 55 covers repeatable decorators and typed registry
generation; demos 56 and 58 cover repeatable runtime layers and demo 57 covers
generic/variadic `Around`. The fixtures cover invalid generated types and values,
bodyless method wrapping, thrown errors, generic expansion, overrides, later
rounds, and cycle errors. The compiler also has persistent cache and
native/browser parity tests. Demo 60 publishes a decorated package with a
detached signature to a temporary local registry, removes the producer source,
then installs and runs a source-free consumer; the fixture script creates an
ephemeral key and trust policy. Local-directory and Git transports are covered
by tests; hosted HTTPS interoperability, package yanking, and browser package
imports remain unavailable or unverified. General arbitrary syntax generation
remains unavailable; see
[`docs/DECORATOR_SEMANTICS.md`](../docs/DECORATOR_SEMANTICS.md) and the feature
catalog for the exact implemented subset.

Other constructs still marked pending or excluded in the feature catalog
include `async fn`/`await`, `task`/`select`, `fn gen`, `|>`, functional
`map`/`filter`/`reduce`, `Thread<T>`, `RwLock`, `Semaphore`, `Barrier`,
`Once<T>`, pointer atomics, and external package publication.
