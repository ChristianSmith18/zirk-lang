# Compiler-Owned Syntax Surface

> **Implementation status:** the compiler does not yet expose the planned
> general public Syntax API. Decorators inspect immutable typed target
> snapshots in a bounded pure executor and use target-specific typed builders.
> Project builds cache validated expansion events. `Around` supports generic
> and variadic targets; repeatable wrappers bind bounded immutable scalar,
> list, map, and typed-record values into one checked runtime layer per application. The `.zpkg` v1 format stores
> typed API and validated provenance. General arbitrary syntax generation
> remains outside this implementation. Signed immutable artifacts are
> supported through local-directory and Git registries, with HTTPS and yank/unyank
> client behavior covered by local TLS fixtures. Independently hosted HTTPS
> interoperability remains unverified. See
> [Decorator Semantics](../../DECORATOR_SEMANTICS.md).

A target block uses `match target.transform` in the fixed order
`Inspect -> Augment -> Wrap`.

- `Inspect(context)` validates typed structure and emits diagnostics without committing mutations.
- `Augment(builder)` adds compatible declarations or contracts with target-specific hygienic builders.
- `Wrap(wrapper)` wraps a callable with a body.

Within `Wrap`, `match target.wrap` exposes `Before()`, `After(result)`, `After(result, transform)`, `Catch(error)`, or exclusive `Around(next)`. `After(result)` observes; its second form can invoke the non-escaping one-shot `transform` capability. `Void` uses `After()`. `Catch` may recover or rethrow but cannot hide unhandled errors. `_` consumes an explicit payload position and variant arity remains exact.

Generated layers keep the original declaration and its signature in place.
`Around` retains generic parameters, constraints, defaults, labels, and checked
effects; variadic forwarding preserves the rest list through explicit spread.
`Catch` handles each checked thrown type and rechecks its handler so recovery
and propagation remain visible; it requires a declared `throws` contract.
Repeatable runtime wrappers produce one typed layer per application. Only
detached scalar literals and literal defaults can be bound; unsupported values
fail before the group commits. Builders cannot delete user API or create
public conflicts; generated declarations re-enter ordinary semantic checks.

---

**Previous:** [← Decorator Targets](03-decorator-targets.md) · **Next:** [ Compile-Time Reflection](05-compile-time-reflection.md)
