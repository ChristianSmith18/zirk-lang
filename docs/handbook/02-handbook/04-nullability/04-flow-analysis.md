# Flow Analysis

After code proves a nullable value is non-null, flow analysis narrows it to the underlying type on that path.

```zirk
if user != null {
    stdout.println(user.name);
}
```

The proof has a scope and can be invalidated by mutation or aliasing that changes the value. The compiler must not retain a narrowing when intervening behavior could restore `null`.

## When a narrowed place is tested again

The proof is enough by itself for a place nothing can write: an `inmut` local, or an
immutable field reached through `this` or `inmut` locals.

Any other place can change after the test: a `mut` field can be written through another
reference to the same object, by a call, or by a concurrent task. Reading such a place
tests it again, whether the test proved it non-null, of a subclass, or of a union member.
If that no longer holds by then, the read throws `InvalidCastError`; it never produces a
value of another type where the narrowed type is expected. This applies to a `mut` local
too, which a later iteration of a loop can have reassigned. Comparing the place with `null`
reports what it holds now and does not throw.

```zirk
if box.text != null {
    clear(alias); // `alias` and `box` are the same object
    stdout.println(box.text); // throws InvalidCastError
}
```

To keep using the value that was tested, bind it to a local before anything can write it.

Early returns often produce the clearest narrow path:

```zirk
if user == null {
    return;
}
stdout.println(user.name);
```

Matching a union provides the same principle with explicit alternatives and exhaustiveness.

---

**Previous:** [← Null Coalescing](03-null-coalescing.md) · **Next:** [ Common Nullability Errors](05-common-nullability-errors.md)
