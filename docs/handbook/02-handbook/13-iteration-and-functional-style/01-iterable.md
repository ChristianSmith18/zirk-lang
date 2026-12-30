# `Iterable`

An iterable can produce an iterator over values of a known element type. `for ... in` consumes this contract rather than depending on a specific collection representation.

```zirk
for user in users {
    println(user.name);
}
```

The iterable contract documents ordering, repeatability, mutation behavior, errors, blocking, and cancellation. A one-shot stream and an in-memory list may both be iterable without being interchangeable in cost or lifetime.

Arrays, lists, sets, maps, ranges, generators (planned, not available), and `String` implement iterable
contracts. Iterating a string produces its public character units in text order:

```zirk
for character in "Zirk" {
    println(character);
}
```

A user-defined class becomes iterable by implementing `Iterable<T>` and
returning an `Iterator<T>` from `iterator()`.

The contract is covariant and yields the stored elements:

This is the language's own declaration, shown for reference; a program does
not declare it again.

```zirk
contract Iterable<out T> {
    iterator(): Iterator<T>;
}
```

A loop variable that holds a reference shares the element's object, so
mutating that object is visible in the collection. To replace the element
itself, use an indexed place or another explicit collection mutation
operation.

---

**Previous:** [← Iteration and Functional Style](README.md) · **Next:** [ Iterator](02-iterator.md)
