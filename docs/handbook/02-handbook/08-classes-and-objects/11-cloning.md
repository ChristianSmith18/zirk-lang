# Cloning

`clone()` exists only through an explicit trait. It may be derived when every field is cloneable.

Cloning must state whether nested identity-bearing values are shared or cloned according to their contracts. It is not an automatic substitute for resource transfer, and external handles may be impossible or unsafe to duplicate.

Prefer immutable sharing when no independent mutation is needed. Clone only when the domain requires a separate value or identity.

Assignment of a class instance shares the same managed reference:

```zirk
mut first = User(name: "Ada");
mut second = first;

second.name = "Grace";
stdout.println(first.name); // "Grace"
first is second; // true
```

An explicit clone produces an independent logical object when the class
implements `Clone` (derived automatically when every field is itself
`Clone`, or written explicitly as `implements Clone`). The compiler also
derives `Clone` for an algebraic enum when every payload is cloneable; lowering
dispatches on the active variant and reads only its initialized payload. A
class field of such an enum is cloneable under the same condition. Fields or
payloads containing a `Pointer<T>`, `Resource`, or other non-`Clone` value
remain compile-time errors.

```zirk
mut independent = first.clone();
independent.name = "Linus";

first is independent; // false
```

Destructuring copies the extracted values according to their own semantics. It
does not silently deep-clone nested class references. Reconstruct a new object
from destructured values when a new identity is intended.

`clone()` is the explicit escape from shared-reference behavior. Its contract must specify depth: a deep clone recursively produces independent mutable referents, while an explicitly documented shallow clone may retain nested aliases. `inmut::strict` does not itself clone; clone first, then choose the binding permission for the independent result.

Reading a field or element never clones; it shares the referenced object. The
derived `clone()` of a class, tuple or enum copies the objects it reaches.

## Cloning a collection

`clone()` on an `Array`, `List` or `Map` copies every element or map value as
above, at any depth: nested collections are copied too, and an object held twice
is copied once. Each element and value type must be `Clone`, so inside a generic
function the type parameter needs `T from Clone`.

```zirk
mut users: List<User> = [User(name: "Ada")];
mut copy = users.clone();
copy[0].name = "Grace";
stdout.println(users[0].name); // "Ada"
```

Map keys and set elements that are matched by identity, such as class
instances, stay the same objects in the copy, so `map[key]` and
`set.contains(item)` still find them. Text keys and elements are copies.

A class that declares `clone()` returning its own type is copied by that method
wherever the collection holds one of its instances: as an element or map value,
or inside a tuple, enum payload, union, nullable or nested collection that is
one. It is called once for each place that holds the instance. A field of a
class instance is copied with its class, field by field. A type that contains
itself and also reaches a declared `clone()` cannot be cloned in a collection.

The `clone()` of a tuple, enum or union does the same for each instance it
holds, however deeply.

## Cloning through a base class

`value.clone()` follows the class of the variable, and elements of a collection
follow the same rule with their element type:

- If that class declares `clone()`, the call is dispatched like any method, so a
  subclass override runs.
- Otherwise the instance is copied field by field as the class it really is. A
  `clone()` that only a subclass declares is not used, and every subclass must be
  `Clone`.

---

**Previous:** [← Object Identity](10-object-identity.md) · **Next:** [ Nested, Inner, and Local Classes](12-nested-classes.md)
