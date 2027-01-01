# Generators

Generators produce a sequence incrementally instead of constructing every element first. They are useful for large, computed, or potentially unbounded sequences.

```zirk
fn gen count_from(start: Int32): Int32 {
    mut current = start;
    while true {
        yield current;
        current++;
    }
}

for number in count_from(10) {
    println(number);
    if number == 12 break;
}
```

Calling `count_from` runs nothing and builds no array. It answers a
`Generator<Int32>`, and each request for a value resumes the body after the
previous `yield`, with locals such as `current` as they were. The declared
`Int32` is the type of each value, not of the call, and it is always written.

`Generator<T>` is an `Iterator<T>` and an `Iterable<T>`, so the
[iterator operations](../../04-standard-library/06-std-collections.md) work on it:

```zirk
inmut first_even = count_from(1).filter((n: Int32) => n % 2 == 0).first();
inmut three = count_from(10).take(3).to_list();
```

A generator is consumed once. Call the function again for a new sequence.
`return;` ends it; `return value;` does not compile, since values leave by
`yield`.

## Leaving before the end

Leaving a loop with `break`, `return` or an exception finishes its generator:
the body does not go on, and every `finally` and `match with` that was open
around the `yield` runs, exactly once. Operations that stop early, such as
`first`, `find`, `any` and `take`, do the same.

```zirk
fn gen lines(): String {
    try {
        yield "one";
        yield "two";
    } finally { println("closed"); }
}

for line in lines() { break; }   // prints `closed`
```

After that the generator has no more values. To read one by hand, call `next()`
and finish it with `close()`; closing one that ended, or that never started,
does nothing. A generator that is dropped without either is collected, and its
cleanup does not run. The same holds for one kept inside an iterator class of
your own, which has to call `close()` itself.

## Errors

What the body throws reaches whoever asked for the value, after the values
already given, and the generator is then finished. `fn gen` cannot declare
`throws`, because `next()` declares no errors: yield a `Result` for an expected
failure, which is never turned into `Iteration.Done`.

## Limits

- `yield` is allowed only in the body of a `fn gen`. A lambda inside it is a
  function of its own.
- `yield` cannot appear inside `finally`, `unsafe`, `parallel` or `concurrent`,
  which have to finish once they start.
- `unsafe`, `const` and decorators do not apply to a `fn gen`, and class methods
  cannot be generators yet. A method can return the generator of a function.
- A `Pointer<T>`, a native view or a borrowed view cannot be a parameter of a
  `fn gen`, nor be in scope at a `yield`: each is only good in the call that made
  it.
- A generator that asks itself for a value while it is running throws
  `IteratorInvalidatedError`.

---

**Previous:** [← Iterator](02-iterator.md) · **Next:** [ map](04-map.md)
