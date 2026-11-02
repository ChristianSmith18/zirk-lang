# Write a Decorator

Zirk decorators are typed compile-time programs. They inspect an immutable
target snapshot, report diagnostics, and generate declarations only through
validated builders. Their applications and compile-time values are erased
after expansion.

> **Current implementation:** all five targets can be inspected. The compiler
> supports typed initialized members, checked-helper methods, contracts,
> descriptors, ordered registries, string length validation, and numeric
> bounds across built-in integer, binary-float, and Decimal families, and
> function and concrete method `Before`/`After`/supported `Around`/typed `Catch` wrappers, bounded
> generated-application rounds, and a project-scoped expansion cache. Generic
> and variadic `Around` and per-application repeatable runtime wrappers are
> implemented with native/interpreter parity. The `.zpkg` v1 flow packages and
> verifies typed API, portable IR, and provenance before locked imports.
> Signed publication and yank/unyank client behavior are tested with local/Git
> registries and loopback HTTPS fixtures. Browser imports support verified
> in-memory graphs and selected generic calls. Independently hosted HTTPS
> interoperability remains unverified. See
> the [feature status](../../init/ZIRK_FEATURE_STATUS.md) and [normative
> semantics](../06-metaprogramming/01-decorators.md).

**Prerequisites:** [Decorator Semantics](../06-metaprogramming/01-decorators.md),
pattern matching, callable types, and generated diagnostics.

## Validate fields and parameters

Start with the runnable [attribute demo](../../../demo/51-decorador-atributo.zrk).
Its `StringAttribute` decorator checks the field type, and its
`NonEmptyAttribute` builder generates a checked non-empty validation. The
[parameter demo](../../../demo/54-decorador-parametro.zrk) applies a minimum to
a constructor parameter. Paired fixtures show both invalid values and
invalid declared types:

- [`51-atributo-valor-invalido.zrk`](../../../demo/fixtures/51-atributo-valor-invalido.zrk)
- [`51-atributo-tipo-invalido.zrk`](../../../demo/fixtures/51-atributo-tipo-invalido.zrk)
- [`54-parametro-minimo-invalido.zrk`](../../../demo/fixtures/54-parametro-minimo-invalido.zrk)
- [`54-parametro-tipo-invalido.zrk`](../../../demo/fixtures/54-parametro-tipo-invalido.zrk)

These builders currently expose `require_nonempty()` for `String` fields and
`require_at_least(minimum)` for `Int32` parameters. The generated code returns
through ordinary name resolution, type checking, effect inference, and safety
validation.

## Wrap functions and methods

The [function demo](../../../demo/52-decorador-funcion.zrk) shows nested
`Before`, `Around`, and `After(result, transform)` behavior. The closest
decorator runs innermost; the transform can be called at most once. The
[method demo](../../../demo/53-decorador-metodo.zrk) shows a concrete instance
method. The [throwing fixture](../../../demo/fixtures/53-wrapper-throws.zrk)
demonstrates `Catch(error)` recovery while preserving rethrown variants.
Wrapping a bodyless method is rejected by
[`53-decorador-metodo-sin-cuerpo.zrk`](../../../demo/fixtures/53-decorador-metodo-sin-cuerpo.zrk).

`Around` retains generic parameters and constraints and forwards variadic
arguments with explicit spread. The [generic/variadic demo
57](../../../demo/57-decorador-around-generico-variadico.zrk) covers functions,
methods, defaults, labels, declared errors, and zero/one/multiple rest values.
The [repeatable runtime demo
56](../../../demo/56-decoradores-repetibles-runtime.zrk) binds distinct
configuration literals into separate checked wrapper layers. Every wrapper is
checked against the original parameters, return type, visibility, receiver,
and declared `throws` contract.

## Generate public class data

The [class demo](../../../demo/50-decorador-clase.zrk) inspects a class, adds a
public field, and emits a typed static descriptor. The
[repeatable framework demo](../../../demo/55-decoradores-framework-repetibles.zrk)
groups contiguous middleware applications, checks ordering dependencies,
uses a pure helper, and emits one typed static registry.

Explicit generated applications can run in later bounded rounds. The
[later-round fixture](../../../demo/fixtures/57-expansion-en-rondas.zrk) shows
a successful application; the
[cycle fixture](../../../demo/fixtures/58-expansion-circular.zrk) shows the
source-linked recursion diagnostic.

## Pure execution and caching

Decorator execution has no filesystem, network, process, environment, clock,
randomness, FFI, unsafe, or concurrency operations. Pure helper calls and
supported control flow execute under deterministic fuel, allocation, call
depth, builder-operation, output, and round limits. Failed or cancelled
expansions do not publish cache entries. Cache hits still pass through builder
validation and semantic checking.

The [cache benchmark record](../../benchmarks/decorator-cache-2026-10-31.md)
documents cold, warm, target-change, helper-change, and repeatable-group
measurements with the toolchain and hardware used.

## Verify the examples

From the repository root, run the six demos and the wrapper fixture with
`zirk run`. The compiler's focused tests also cover invalid targets, typed
arguments, ordering and cycles, generated API collisions, purity, cache
invalidation, browser/native parity, editor queries, cancellation, and erasure.
The [decorator semantics](../../DECORATOR_SEMANTICS.md) page records the full
language contract and the implemented subset.

---

**Previous:** [← Call a C Library](06-call-a-c-library.md) · **Next:** [ Reference](../11-reference/README.md)
