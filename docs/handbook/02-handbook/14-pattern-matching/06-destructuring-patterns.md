# Destructuring Patterns

Direct destructuring supports object values and tuples. It binds the stored
values, so a reference binding shares the object.

```zirk
inmut { id, name, ...rest } = user_record;
inmut (status, count) = response_tuple;
```

> **Implementation status:** an object pattern needs a `...rest` binding
> today, and `match` does not accept object or list patterns yet. Use a direct
> binding, or read the attributes.

Inside `match`, tuple patterns select a branch and bind the components:

```zirk
match point {
    (0, 0) => origin();
    (x, 0) => axis_x(x);
    (0, y) => axis_y(y);
    (x, y) => point_at(x, y);
}
```

Exhaustiveness is computed over the combination of elements: a match over two
booleans needs all four pairs, or a binding or `_` that takes the rest, and the
diagnostic names a combination that is missing. A tuple pattern never matches
`null`, so a nullable tuple also needs a `null` or `_` arm. Elements may be
literals, `null`, bindings, `_`, nested tuples, and enum variants. A tuple
carried by an enum payload is destructured in place, as in
`Shape.Pair((0, name))`.

An algebraic enum is not destructured directly. Its payload is selected and
extracted only inside `match`; a nested object or tuple pattern may then inspect
that payload.

Attribute names and types are checked. Bindings remain local and may be renamed
with `attribute -> local_name`. `...rest` collects the remaining attributes of an object or elements of a list.

> **Implementation status:** renaming with `->` is not available yet.

Destructure only the data the decision uses. Binding many fields can couple the branch to representation details unnecessarily.

---

**Previous:** [← Union Patterns](05-union-patterns.md) · **Next:** [ match as a Statement](07-match-as-statement.md)
