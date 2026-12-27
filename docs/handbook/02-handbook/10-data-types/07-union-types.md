# Union Types

`A | B` admits a value whose static type is one of the listed alternatives.
Unions accept any number of alternatives. The compiler flattens nested unions,
removes duplicates and `Never`, and removes alternatives already covered by a
wider member. Order and alias spelling do not change the canonical union.

> **Runtime boundary:** type formation and semantic checking cover more
> combinations than the current executable representation. Lowering, native
> and interpreter parity, target coverage, and GC tracing remain dependent on
> the alternative families and containing operation. Unsupported combinations
> must be diagnosed before backend emission. See the [feature-status
> matrix](../../11-reference/12-feature-status.md) for the tested families and
> remaining gaps.

```zirk
fn normalize(value: String | Int32): String {
    return match value {
        "ready" => "text";
        42 => "number";
        _ => "other";
    };
}
```

Code must narrow a union before using operations unavailable on every member.
`T?` is shorthand for `T | Null`.

A value of a union, or a nullable value, widens into any union that holds all of
its alternatives. A value that is not itself an alternative goes to the one that
accepts it: an alternative of its own type first, then a numeric alternative of
the same family, then the alternative that every other accepting alternative
also accepts. When none of these settles it, the compiler reports the ambiguity;
the order in which the alternatives are written never decides. Convert with `as`
to name the alternative.

Printing or interpolating a union prints the alternative it holds, so every
alternative must have a text form. A record has none, also inside a tuple, a
collection, an enum payload or a class field. `==`, `contains` and `remove`
compare the alternative held and then its content, and require every
alternative to define equality.

Before narrowing, only members and operators valid for every alternative with a compatible result are available. `String | Int32` therefore has `to_string()`, but not native `+`. Narrow with `match`, a type pattern, or proven flow analysis; Zirk does not select an alternative dynamically to rescue an invalid operator.

Prefer an enum when alternatives form one owned closed domain with meaningful case names or payloads. Use a union when existing types themselves are the alternatives.

Literal alternatives preserve their exact value and owning type. For example,
`type Status = 200 | 404;` accepts only those two `Int32`
values. The same form works for Boolean, String, Char, Decimal, binary Float,
Duration, and enum cases. Literal values are written directly. Temporal values
must use their owning constructors (`Date(2026, 12, 25)`, `Time(9, 30)`,
`DateTime(Date(2026, 12, 25), Time(9, 30))`) as literal type atoms; bare ISO
spellings are not accepted in type position. These forms accept integer
components only; arbitrary calls and computed expressions are not singleton
type atoms.

Structural alternatives can use a literal property as a discriminant:

```zirk
type Enabled = { active: true; label: String };
type Disabled = { active: false; reason: String };
type Choice = Enabled | Disabled;
```

When an object literal is checked against `Choice`, the compiler checks each
candidate, uses required properties and literal values to select a unique
alternative, and rejects ambiguous or unmatched literals. Before narrowing,
only compatible properties and methods common to all alternatives are
available. A stable discriminant can narrow a branch; writes or effects that
may mutate the tested path invalidate the refinement.

A value narrowed to a literal is used as its base type: it can be printed,
computed with, converted and passed as an `Int32`, a `String` and so on. The
literal still counts for exhaustiveness, for assignment to a literal union and
for rejecting a comparison between values narrowed to different literals.

## API

A union admits a value of any listed alternative; `T?` is `T | Null`. The
compiler normalizes unions (order, duplicates, subsumption, `Never` removal).

### Members

Only members valid for **every** alternative with a compatible result are
available before narrowing:

| Member | Type | Description | Status |
| --- | --- | --- | --- |
| Common member | Shared compatible type | Available when every member provides it | implemented |
| `to_string()` | `String` | Available for value-producing types | implemented |

Narrow with `match`, a type pattern, or proven flow analysis. Zirk does not
select an alternative dynamically to rescue an invalid operator.

### Examples

```zirk
fn normalize(value: String | Int32): String {
    return match value {
        "ready" => "text",
        42 => "number",
        _ => "other",
    };
}
```

---

**Previous:** [← Type Aliases](06-type-aliases.md) · **Next:** [ Class, Contract, or Object?](08-class-or-record.md)
