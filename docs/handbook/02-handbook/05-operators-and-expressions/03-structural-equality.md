# Structural Equality

`==` and `!=` compare values according to their structural equality contract.

```zirk
if expected == actual {
    stdout.println("same value");
}
```

For composite values, structural equality concerns relevant contents rather than whether two references identify the same instance. A type's equality contract must remain consistent and cannot depend on unstable addresses.

## What is compared

| Type | `==` compares |
|---|---|
| scalars, `String`, `Char`, temporal values | the value; floating point follows IEEE (`NaN` differs from itself) |
| enum | the case, then its associated values |
| tuple, record | each member; a record compares the properties its type declares |
| `Array`, `List`, `Deque`, `Queue`, `Stack` | the length, then the elements in order |
| `Set`, `Map` | the same members, or the same keys with equal values, in any order |
| range | its bounds, step and inclusiveness |
| class with `_equals` | what `_equals` returns |

A nullable member equals another when both are absent, or both are present and
equal. A class reference held by one of these values compares through
`_equals` when its class declares it, and by identity otherwise. An element of a
collection needs equality of its own, so a class element declares `_equals`.
`contains` on arrays and lists compares elements the same way. If `_equals`
changes the size of a collection while it is being compared, the two are
different.

A class without `_equals`, a contract or `Object` value, a function, a union
whose members are not all literal types, a `PriorityQueue`, a `SecretString`,
and any value or collection holding a function, such a union or a secret have no
equality, and comparing them is a compile error. Generic code is checked with
the type arguments it is used with:

```zirk
fn differ<T>(a: T, b: T): Boolean { return a != b; }
differ(Account(1), Account(1)); // error: `Account` does not define equality
```

Use `is` when identity itself is the question. Choosing `==` for identity-sensitive logic can accidentally equate distinct mutable entities with equal current fields.

---

**Previous:** [← Comparison](02-comparison.md) · **Next:** [ Object Identity](04-object-identity.md)
