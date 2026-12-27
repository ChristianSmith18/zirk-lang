# `assert` and `expect`

Assertions cover equality, identity, truth, nullability, results, exceptions, collections, and approximate decimals. Failures show source location, actual and expected values, and a useful diff.

Use one assertion vocabulary consistently; helper APIs should preserve the original source span.

```zirk
assert.equal(actual, expected);
assert.identical(first, alias);
assert.approx(measured, expected, tolerance: 0.001);
assert.is_ok(result);
expect(users).to_contain(expected_user);
expect((): Void => { load(); }).to_throw<LoadError>();
```

`equal` uses Zirk `==`; `identical` uses identity `is` and therefore applies only to
reference-backed values. Approximate comparison requires an explicit finite,
non-negative tolerance—there is no hidden global epsilon. Result assertions use
`Ok/Error`; `Value/End/Error` assertions belong to the specific stream enum.

A failure shows both values and the assertion's own file, line and column, also
when the assertion is inside a helper. Secret values stay `<redacted>`.
Throwable assertions execute an explicit closure and may check the type, `code:`
and `message:`.

Equality of `Array`, `List`, `Map`, `Set`, type parameters and variants with data
is a compile error: use `assert.sequence_equal` for ordered collections, or
match the variant.

---

**Previous:** [← End-to-End Tests](02-e2e-tests.md) · **Next:** [ Test Permissions](04-test-permissions.md)
