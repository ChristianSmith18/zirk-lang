# Decorator Expansion in the Frontend

Decorators are compile-time transformations over immutable validated syntax.
They are part of the frontend between initial semantic analysis and portable IR,
not runtime reflection and not unvalidated textual macros.

> **Implementation status:** the compiler resolves applications, executes
> bounded pure decorators, inspects all five targets, erases compile-time
> syntax, and materializes the closed typed builder catalog: initialized class
> members, checked-helper methods, compatible contracts, immutable descriptors,
> and ordered typed registries. Function/concrete-method `Before`, `After`,
> `Around`, and typed `Catch` composition for declared `throws` types,
> including one-shot result replacement, is implemented. Typed static registry
> aggregation, String non-empty/minimum/maximum length validation, numeric
> parameter bounds across built-in integer, binary-float, and Decimal families,
> bounded generated-application rounds, project cache reuse, and CLI/LSP/browser
> diagnostic origins are implemented. Native/browser output, diagnostics, and
> generated public-symbol parity is tested for all five targets and supported
> wrappers. Generic/variadic `Around` and per-application repeatable runtime
> layers are implemented. Local `.zpkg` v1 creation, verification, and locked
> artifact import preserve typed API and structured provenance. The package
> manager separately supports signed immutable artifacts from local-directory
> and Git registries, verifies trust and raw artifact bytes before `.zpkg`
> decoding, and carries imported origins into diagnostics. Browser package inputs verify caller-supplied signed graphs and support
> generated declarations plus selected generic free-function/method execution.
> HTTPS registry publication and yank/unyank client behavior are covered by
> local TLS fixtures; independently hosted interoperability remains unverified. Registry transport and signing happen outside pure compile-time
> decorator execution.
> This chapter also describes the full required compiler behavior. The
> language-facing API is owned by the [Metaprogramming](../06-metaprogramming/README.md)
> unit and [Decorator Semantics](../../DECORATOR_SEMANTICS.md).

## Expansion sequence

For each applicable source region the compiler performs:

```text
parse source
  → resolve and type original declarations
  → validate decorator graph/order
  → Inspect all applicable targets
  → commit compatible Augment operations
  → resolve/type/validate augmented declarations
  → compose Wrap operations
  → resolve/type/flow/effect/safety validation
  → repeat only for explicitly generated decorator applications
  → erase decorator machinery
```

`Inspect`, `Augment`, and `Wrap` are strict phases. Inspection cannot mutate a
target. Augmentation completes before executable wrapping so all wrappers see
the final checked signature and members.

## Target and transform dispatch

Only the five Zirk 1.x targets are accepted: class, attribute, function, method,
and parameter. A decorator selects its target block and transformation variant
through ordinary `match` syntax. Unsupported targets receive a targeted
diagnostic rather than falling into a generic parser error.

All compiler-provided values enter through explicit target, context, operation,
application, or local bindings. The engine does not invent implicit variables
inside decorator bodies.

## Ordering and dependencies

Applications evaluate top-to-bottom and compose outer-to-inner. `requires`,
`before`, and `after` validate visible source order; they never silently reorder
applications. A violation identifies both applications and the declared
constraint.

Self-dependencies and cycles are invalid. Cycle diagnostics show the complete
cycle. If the same decorator appears as its own `requires`, `before`, or `after`
dependency, the compiler rejects the graph before executing any application.

Contiguous uses of a repeatable decorator form one ordered group. Its explicit
`applications` payload contains each application and typed arguments. No
undeclared `application` singular binding appears by magic.

## Hygiene and generated API

Private generated declarations receive unforgeable compiler identities. Source
text cannot capture them by choosing the same spelling. Public generated names
are ordinary API and collisions fail with all source/generation origins.

Generated public declarations/descriptors enter `public.api`, documentation,
compatibility analysis and dependency invalidation. Private unused output
remains eligible for dead-code elimination.

## Revalidation

Every generated node passes the same parser/builder invariants, name resolution,
typing, flow/effect analysis, visibility, permission inference, resource safety,
concurrency safety and unsafe rules as handwritten code. The Syntax API cannot
fabricate an invalid node or mark an unchecked node as valid.

Wrappers must preserve parameters and successful return behavior unless the
decorator's public contract explicitly changes them. Added throwable, Result,
resource, permission or cancellation behavior becomes visible in checked
metadata and diagnostics.

## Build effects and capability requirements

The current Syntax API exposes no protected host operations to decorator code.
`.zkinit` has one `requires` list and no build/runtime permission phases. If a
future compiler service performs a protected effect, it must define a concrete
operation boundary and consent behavior before exposing that service.

Project builds persist validated compile-time events under
`.zirk/cache/decorators`. Versioned SHA-256 keys include decorator and reachable
helper source, typed arguments, target metadata, project identity and globals.
Writes wait until final semantic validation succeeds; cancelled and failed
expansions do not publish entries. Entries are written to a temporary file and
renamed into place. Platforms that cannot replace a destination with rename may
expose a temporary cache miss during replacement, never partial JSON. Corrupt,
stale, oversized, and wrong-project entries are misses, and so is any entry that
this user's compiler did not write: each one is authenticated with a secret that
is never in the project. Cache hits still pass
through typed builder validation and ordinary semantic checking. Generated
class fields, contracts, validators, descriptors and static registries return
through normal semantic validation. Initial cache timings and deterministic
limits are recorded in the [cache benchmark](../../benchmarks/decorator-cache-2026-10-31.md).

## Bounded rounds and cycles

Generated decorator applications may enter later expansion rounds only when
explicitly emitted. The compiler bounds rounds/nodes/work and detects structural
recursion using application and generated-origin identity. Exceeding a limit is
a deterministic diagnostic, not an infinite build or stack overflow.

## Incremental fingerprint

Each decorator/target/phase slot stores one validated expansion event stream.
Changing that target, an argument, decorator/helper source, project globals or
compiler/API version changes its fingerprint. Unrelated slots remain reusable
when their observable target metadata is unchanged. Decorator execution
receives no host grants or external observations.

## Origin mapping and debugging

Generated diagnostics keep the location in decorator or generated source and
attach related locations for the source application and each generated round.
CLI and LSP preserve the chain; the browser diagnostic contract returns related
source ranges. Portable IR and native debug locations retain generated source
spans. Source-free package consumers map tested generated-API diagnostics back
to decorator origins; broader malformed-package and diagnostic combinations
remain subject to the evidence in the support matrix.

## Erasure and runtime descriptors

Decorator functions, applications and arguments are erased after validated
expansion. Zirk has no automatic runtime retention or
`Reflection.decorators(...)`. Frameworks generate ordinary typed route,
serialization, injection or validation registries when runtime data is needed.

---

**Previous:** [← Type Checker](04-type-checker.md) · **Next:** [Diagnostic Recovery →](04b-diagnostic-recovery.md)
