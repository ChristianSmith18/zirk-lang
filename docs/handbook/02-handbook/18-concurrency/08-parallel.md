# `parallel`

`parallel { ... }` opens a CPU-bound region on a separate worker pool, not the
cooperative executor `concurrent`/`spawn` use.

```zirk
parallel {
    for item in files {
        compress(item);
    }
}
```

An optional `;`-separated header sets `cores` before the block:

```zirk
parallel; cores: 4 { for item in files { compress(item); } }
parallel; cores: -1 { for item in files { compress(item); } } // leave one core free
parallel; cores: 1 ..= 8 { for item in files { compress(item); } } // runtime picks
```

`cores: N` (`N > 0`) requests `N` worker threads; the runtime caps the pool at
64 workers. `cores: -N` requests the detected core count minus `N` — a runtime
error if that leaves zero or fewer, then the same 64-worker cap applies.
`cores: A..=B` lets the runtime choose within the range, subject to the cap.
When absent, the region requests every detected core, also capped at 64.
`cores: 0` is a compile-time error.

A `parallel` region performs no I/O and no suspension: `Timer.*`, `spawn`,
`concurrent { }`, and printing are all rejected inside one — pool threads have
no safe points for them. A value copies into the region and a reference is shared
with it, without copying, whether it is bound with `mut` or `inmut` (see
[Transfer, Sharing, and Captures](17-transfer-sharing-and-captures.md)). Types
that cannot be shared between threads, such as resources, are rejected.

Inside the region everything captured is immutable, as if held by
`inmut::strict`; nothing has to be declared. A write to a captured value,
directly or through a call, an element, a field or an alias, is a compile
error. Return the new value from the region, keep a shared counter or flag in an
`inmut::strict` `Atomic`, or work on a `clone()` made outside. The same rule
covers `.parallel` adapters and `Parallel.each`, whose input and elements count
as captured, and `Thread.run`.

The caller waits for the region or the thread, so the value is writable before
it and again after it. Only tasks can run meanwhile: `spawn` and `concurrent`
branches, `Concurrent` and `Timer` callbacks, services and request handlers. A
value that a region or a thread reads may not be written by a task that can
reach it, and the error names the write and the read. Take a `clone()` before
the region or the thread to give it its own copy. When a task that may outlive
its launcher (`Concurrent.detach`, a timer, a service, a request handler)
starts the region or thread, the launcher runs beside it, so its writes count
as well.

`parallel { }` may also be used where an expression is expected, and then
types as its final expression:

```zirk
inmut total = parallel { compute() };
```

---

**Previous:** [← Channels](07-channels.md) · **Next:** [ parallel for](09-parallel-for.md)
