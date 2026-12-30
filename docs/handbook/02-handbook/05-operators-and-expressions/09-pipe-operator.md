# Pipe Operator

`value |> step` passes `value` to the call on its right, so a chain of
transformations reads from left to right.

```zirk
import { println } from std.io::stdout;

fn double(value: Int32): Int32 {
    return value * 2;
}

fn add(value: Int32, extra: Int32): Int32 {
    return value + extra;
}

println(2 + 3 |> double |> add(1));
```

The last line prints `11`: it means `add(double(2 + 3), 1)`.

## What a step can be

| Written | Means |
|---|---|
| `x \|> f` | `f(x)` |
| `x \|> f(a, name: b)` | `f(x, a, name: b)` |
| `x \|> object.method(a)` | `object.method(x, a)` |
| `x \|> f(a)(b)` | `f(a)(x, b)` |
| `x \|> (make(a))` | `make(a)(x)` |
| `x \|> ((v: Int32): Int32 => v)` | the lambda called with `x` |

The value is always the first positional argument. A lambda written as a step
needs parentheses, and a step cannot be reached through `?.`.

## Order and precedence

`|>` is left-associative and binds looser than every other operator except
assignment, including `??` and the ternary. `x |> f ?? y` is therefore an
error; write `(x |> f) ?? y`.

The left side is evaluated once, before the other arguments of the call. A
callee that makes calls of its own, as in `x |> (make(a))` or `x |> f(a)(b)`,
is evaluated before the value, as it is in the call the step stands for.

One chain holds at most 1,000 steps, the same limit as for the other operators;
past it, bind part of the chain to a name.

A pipe is exactly the call it stands for: parameter types, ownership, `throws`
and permissions apply as they do there, and a nullable or `Result` value is not
propagated on its own. Break a long chain before each `|>`:

```zirk
inmut total = 1
    |> add(2)
    |> double
    |> add(extra: 3);
```

---

**Previous:** [← Compound Assignment](08-compound-assignment.md) · **Next:** [ Ranges](10-ranges.md)
