# Value and Reference Semantics

Every Zirk value belongs semantically to a class, but that does not require uniform heap allocation. The compiler may represent simple values inline and choose stack, heap, move, or reference-counting strategies internally.

Language semantics describe observable behavior: whether assignment copies an independent value, shares identity, or follows a type-defined contract. Representation is an optimization detail unless an ABI boundary makes layout explicit.

Use `==` for structural equality and `is` only for types with observable reference identity:

```zirk
if first == second { /* equal contents */ }
if first is second { /* same observable instance */ }
```

`inmut` prevents rebinding but does not change the underlying type's value/reference behavior. `inmut::strict` adds a transitive mutation guarantee. Zirk 1.x does not expose ownership or reference counting as public syntax.

String is the simplest visible reference example: assigning it shares one
mutable instance, while `clone()` creates independent content. Temporal values
and tuples/enums are value-semantic and expose no `is` identity. The former
`record` declaration form was removed; use a tuple for positional values or an
algebraic enum for closed alternatives.

## Whole references, projections, and places

Whole-reference assignment, argument passing, returning, and closure capture
share the referent. Reading inside a reference—an attribute, index,
destructured component, pattern binding, projected argument, or projected
return—yields the stored value. A value is copied. A reference shares the same
object. A copied tuple or enum still shares the references it holds. No `Clone`
is needed.

```zirk
mut users = [User(name: "Ada")]
mut alias = users // shares the whole list
mut first = users[0] // the same User as users[0]
users[0].name = "Grace" // place write
stdout.println(first.name) // Grace
```

The same expression can be a read or a place. On the left of assignment,
`users[0].name` retains its path and writes original storage. When read, it
yields what is stored there. A slice is a new collection that holds the same
elements.

`clone()` is how a program asks for an independent copy. On a class instance,
tuple or enum it copies the objects reached. On a collection it makes a new
collection with copies of the elements and map values; map keys and set elements
matched by identity stay shared.

---

**Previous:** [← Shadowing](08-shadowing.md) · **Next:** [ Everyday Types](../03-everyday-types/README.md)
