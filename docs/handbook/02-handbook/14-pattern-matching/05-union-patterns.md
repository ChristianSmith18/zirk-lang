# Union Patterns

A union value can be narrowed by matching each member type or value form.

> **Implementation status:** `match` cannot select a union member yet. Until
> then, narrow the value with `is`:

```zirk
fn render(value: String | Int32): String {
    if value is String { return value; }
    return value.to_string();
}
```

When `match` can select a member, each one will have its own branch:

```text
return match value {
    String(text) => text;
    Int32(number) => "{number}";
};
```

That expression will be exhaustive because both union members are covered. If a union later widens, the compiler will identify matches that lack the new alternative.

Avoid a wildcard when each union member deserves distinct domain behavior; explicit branches preserve the reason the union exists.

---

**Previous:** [← Enum Patterns](04-enum-patterns.md) · **Next:** [ Destructuring Patterns](06-destructuring-patterns.md)
