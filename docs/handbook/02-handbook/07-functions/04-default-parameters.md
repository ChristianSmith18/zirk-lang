# Default Parameters

A default expression supplies a value when the caller omits an argument.

```zirk
fn connect(retries: Int32 = 3): Result<Connection, ConnectError> {
    /* ... */
}
```

The default must satisfy the parameter type and is evaluated according to the function-call contract. It does not accept an explicitly incompatible or nullable value.

The caller evaluates the default, so it cannot use a parameter of the same
function, method, constructor or lambda. Every other name in it means what it
means where the default is declared, never a binding of the caller.

A call through a function value, such as a local that holds a lambda, must pass
every argument: the function type does not record defaults, so leaving one out
is an error (`E0406`). Declare a named function when callers should be able to
omit it.

Defaults belong in APIs when one behavior is genuinely conventional. If choosing the value has permissions, I/O, or surprising cost, require the caller to be explicit.

---

**Previous:** [← Optional Parameters](03-optional-parameters.md) · **Next:** [ Named Arguments](05-named-arguments.md)
