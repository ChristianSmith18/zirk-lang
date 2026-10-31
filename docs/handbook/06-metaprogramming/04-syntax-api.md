# Compiler-Owned Syntax Surface

> **Implementation status:** the compiler does not yet expose the planned
> general public Syntax API. Decorators inspect immutable typed target
> snapshots in a bounded pure executor and use target-specific typed builders.
> Project builds cache validated expansion events. General generated syntax,
> repeatable runtime wrappers, generic/variadic `Around`, and full package
> provenance remain open; see [Decorator Semantics](../../DECORATOR_SEMANTICS.md).

A target block uses `match target.transform` in the fixed order
`Inspect -> Augment -> Wrap`.

- `Inspect(context)` validates typed structure and emits diagnostics without committing mutations.
- `Augment(builder)` adds compatible declarations or contracts with target-specific hygienic builders.
- `Wrap(wrapper)` wraps a callable with a body.

Within `Wrap`, `match target.wrap` exposes `Before()`, `After(result)`, `After(result, transform)`, `Catch(error)`, or exclusive `Around(next)`. `After(result)` observes; its second form can invoke the non-escaping one-shot `transform` capability. `Void` uses `After()`. `Catch` may recover or rethrow but cannot hide unhandled errors. `_` consumes an explicit payload position and variant arity remains exact.

The supported wrapper subset keeps the original declaration and its signature
in place, so `Before`/`After` retain its generic, variadic, visibility, and
effect contract. `Catch` handles each checked thrown type and rechecks its
handler so recovery and propagation remain visible; it requires a declared
`throws` contract. `Around` currently rejects generic and variadic targets,
and repeatable runtime wrappers fail closed. Builders cannot delete user API or
create public conflicts; class fields, compatible contracts, typed descriptors,
typed registries, and the two documented validation rules re-enter ordinary
semantic checks.

---

**Previous:** [← Decorator Targets](03-decorator-targets.md) · **Next:** [ Compile-Time Reflection](05-compile-time-reflection.md)
