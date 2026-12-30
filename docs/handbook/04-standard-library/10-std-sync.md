# `std.sync`

> **Implementation status — delivered for native programs**, except
> `ConditionVariable`, which is specified only. See the
> [feature status catalog](../../init/ZIRK_FEATURE_STATUS.md).

`std.sync` provides scoped synchronization for shared state: `Mutex<T>`,
`RwLock<T>`, `Semaphore`, `Barrier`, `Once<T>` and `Atomic<T>`. `Mutex` and
`Atomic` are also available without the import. None of this makes standard
collections implicitly thread-safe. The browser interpreter does not run
programs that use them.

A primitive reaches another task only through an `inmut::strict` binding, and
only inside one executor: `spawn` accepts it, while `Thread.run`, `parallel`
and parallel callbacks refuse it.

## Scoped locks

A lock lends its value to a closure, so no guard can escape:

```zirk
import { RwLock } from std.sync;

inmut::strict hits: RwLock<Int32> = RwLock(0);

hits.write((value: Int32): Void => {
    value = value + 1;
});

inmut count = hits.read((value: Int32): Int32 => value);
```

`mutex.with` and `lock.write` lend a writable view; `lock.read` lends a
read-only one. Returned values must be independent of protected storage. The
closure cannot suspend, block or create work, so it cannot take the same lock
again: there is no re-entry and no upgrade from read to write. An exception
releases the lock and keeps the mutations already made; there is no rollback or
poisoning. Waiters are served in arrival order, readers that arrive after a
queued writer wait behind it, and a cancelled waiter leaves the queue.

## Semaphore

`Semaphore(permits)` holds a fixed number of permits. `acquire()` suspends the
task, in arrival order, until one is free; `try_acquire()` never waits. Both
answer `Result<SemaphorePermit, SemaphoreError>`, and the permit is a resource
that returns its slot when `match ... with` leaves:

```zirk
import { Semaphore } from std.sync;
import { println } from std.io::stdout;

inmut::strict slots = Semaphore(2);

match slots.acquire() with permit {
    Ok(permit) => {
        println("working");
    }
    Error(_) => {
        println("closed");
    }
};
```

`SemaphoreError.Unavailable` is the answer of `try_acquire()` when no permit is
free. `close()` may be called more than once; it wakes every waiter with
`SemaphoreError.Closed` and rejects later acquisitions. A cancelled waiter
takes no permit.

## Barrier

`Barrier(participants)` releases its waiters when the last one arrives.
`wait()` answers `BarrierWait.Leader` to that task and `BarrierWait.Follower`
to the others, and the barrier is ready for the next generation. Cancelling a
waiter breaks the barrier: every current and later `wait()` answers
`BarrierWait.Broken`.

## Once

`once.get_or_init(initialize, read)` runs `initialize` if the cell has no value,
then lends the published value, read-only, to `read`:

```zirk
import { Once } from std.sync;

inmut::strict greeting: Once<String> = Once();

inmut length = greeting.get_or_init(
    (): String => "hello",
    (value: String): Int32 => value.length,
);
```

Callers that arrive while another task initializes wait for it. An initializer
that throws or is cancelled publishes nothing: its caller gets the failure, and
the next waiter runs its own initializer. The initializer may suspend; the
`read` closure may not.

## Atomics and diagnostics

Atomics support `Boolean` and signed/unsigned integer widths through 64 bits
where the target provides atomic operations. Their scalar payload is inline in
the GC-managed object. Sequential consistency is the default; weaker memory
ordering requires `unsafe`, and a dynamically invalid ordering raises
`InvalidArgumentError`. Pointer atomics are unsupported. Atomics protect
individual operations, not multi-step invariants.

---

**Previous:** [← std.thread](09-std-thread.md) · **Next:** [Parallel CPU operations →](10a-std-parallel.md)
