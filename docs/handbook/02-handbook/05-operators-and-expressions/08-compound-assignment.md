# Compound Assignment

`+=`, `-=`, `*=`, `/=`, and `%=` combine an operation with assignment.

```zirk
mut total = 0;
total += next_value;
```

The left side must be mutable, and the underlying operator must produce a value assignable to its type. Compound assignment does not authorize an implicit lossy conversion.

The place is evaluated once: in `list_of()[next()] += 1`, `list_of` and `next`
each run one time, and both the read and the write use what they returned. The
same holds for `++` and `--` written as statements.

Evaluation of an addressable left side occurs according to the language's single-assignment contract; overload implementations cannot change precedence or arity.

---

**Previous:** [← Increment and Decrement](07-increment-and-decrement.md) · **Next:** [ Pipe Operator](09-pipe-operator.md)
