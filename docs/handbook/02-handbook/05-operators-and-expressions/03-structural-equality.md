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
| class with `_equals` | what `_equals` returns |

A nullable member equals another when both are absent, or both are present and
equal. A class reference held by one of these values compares through
`_equals` when its class declares it, and by identity otherwise; `contains`
on arrays and lists compares record, tuple and enum elements the same way.

A class without `_equals`, a contract or `Object` value, a function, a union
whose members are not all literal types, an array or other collection, a
`SecretString`, and any value holding a function, such a union, a collection
or a secret have no equality, and comparing them is a compile error. Generic code is checked with
the type arguments it is used with:

```zirk
fn differ<T>(a: T, b: T): Boolean { return a != b; }
differ(Account(1), Account(1)); // error: `Account` does not define equality
```

Use `is` when identity itself is the question. Choosing `==` for identity-sensitive logic can accidentally equate distinct mutable entities with equal current fields.

---

**Previous:** [← Comparison](02-comparison.md) · **Next:** [ Object Identity](04-object-identity.md)
