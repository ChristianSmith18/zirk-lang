# Variance, Recursion, and Runtime Identity

Generic types are invariant by default. Declare `out T` for a result-only
covariant parameter or `in T` for an input-only contravariant parameter.

```zirk
contract Source<out T> { next(): Iteration<T>; }
contract Sink<in T> { accept(value: T): Void; }
class Cell<T> { mut value: T; } // invariant: reads and writes T
```

> **Implementation status:** an `out T` result cannot be wrapped in another
> generic type, such as `Iteration<T>`, yet. `next(): T?` is accepted.

The checker validates every occurrence positionally — this verification is
implemented, not just specified. Returning an `in T`, accepting an `out T`,
or exposing either through mutable storage (`mut value: T` forces invariance)
is a compile-time error. Function types inside a generic member retain their
own variance rules.

Recursive constraints are legal when checking reaches a stable solution. A
type cannot contain itself inline without end; managed `Box<T>` supplies finite
indirection at the recursive edge without weakening safety or strictness.

```zirk
enum Tree<T> {
    Empty,
    Node(value: T, left: Box<Tree<T>>, right: Box<Tree<T>>),
}
```

Generic code may use itself only at the same type arguments, or at arguments
that stop growing. A cycle of functions, classes, or methods that wraps its own
type parameter at each step, such as `grow<T>` calling `grow<Box<T>>`, would
need endless instantiations and is rejected, also when a step of the cycle is a
call through a trait.

> **Implementation status:** `Box<T>` and recursive enums are not available
> yet. Keep the children in a `List`, or use a non-generic class with a
> nullable attribute.

The compiler checks a body once using only declared constraints. Packages keep
portable typed IR; a final build may monomorphize and safely share equivalent
machine code. Runtime identity remains complete, so `List<Int>` and
`List<String>` remain distinct for casts and reflection. Associated types and
higher-kinded parameters are deferred.

Returning an element from a container needs no `Clone`. When `T` is a reference
type, the caller gets the same object:

```zirk
fn first<T>(values: List<T>): T { return values[0]; }
```

---

**Previous:** [← Monomorphization](07-monomorphization.md) · **Next:** [Generic Type Operators →](09-type-operators.md)
