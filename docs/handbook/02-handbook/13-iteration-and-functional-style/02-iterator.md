# `Iterator`

An iterator tracks traversal state and yields successive elements until completion. It hides the storage strategy while exposing one typed sequence.

Consumers must respect whether iteration can fail, block, or be cancelled. Concurrent use requires an explicit thread-safe contract; ordinary iterators are not assumed safe for shared mutation.

Completion is explicit and cannot be confused with a nullable item:

These are the language's own declarations, shown for reference; a program does
not declare them again.

```zirk
enum Iteration<T> { Item(value: T), Done }

contract Iterator<out T> {
    next(): Iteration<T>;
}
```

An item that is a reference shares the source's object. Expected iteration failure appears in a
declared `Result`-shaped item or completion contract, never as a hidden third
meaning of `Done`. Structural mutation of a source invalidates existing
iterators; the next operation reports a deterministic controlled error.

A loop that stops before the end finishes the iterator it was reading when that
iterator is, or reads from, a [generator](03-generators.md). Other iterators
stay where they were, and a later loop goes on from there.

Prefer an iterator-returning API when callers need streaming consumption or composition. Return a collection when callers require stable repeated access or indexing.

---

**Previous:** [← Iterable](01-iterable.md) · **Next:** [ Generators](03-generators.md)
