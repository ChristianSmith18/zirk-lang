# Concurrency and parallelism

Names used here (`Channel`, `Timer`, `Concurrent`, `Parallel`, `Thread`,
`Mutex`) are built in.

## Blocks and jobs

Bindings in a `concurrent` block are branches. One that reads another waits for
it. `spawn` starts a branch with no name of its own; inside the block it can
return a `Job<T>`, and `wait()` collects it.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

fn double(n: Int32): Int32 { return n * 2; }

concurrent {
    inmut job = spawn double(21);
    inmut answer = job.wait();
}
println(answer);

concurrent {
    inmut base = double(3);
    inmut refined = double(base);
}
println(refined);
```

<!-- zirk:output -->
```text
42
12
```

A branch cannot change a captured `mut` variable. Return values, or send them on
a channel.

## Channels

`Channel(capacity)` is a typed queue. `receive()` returns `T?`: `null` once the
channel is closed and empty. A channel is not iterable.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

fn report(results: Channel<Int32>, n: Int32): Void {
    results.send(n);
}

inmut results: Channel<Int32> = Channel(3);
concurrent {
    for n in 1..=3 {
        spawn report(results, n);
    }
}
results.close();

mut total = 0;
for i in 0..3 {
    total += results.receive() ?? 0;
}
println(total);
println(results.receive() ?? -1);
```

<!-- zirk:output -->
```text
6
-1
```

`out` is a reserved word, so do not use it as a name.

## Bounded fan-out

`Concurrent.each(values, task, limit)` runs at most `limit` tasks at once and
keeps input order. The collection must be bound with `inmut::strict`, which
makes it deeply immutable.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut::strict values: List<Int32> = [1, 2, 3, 4];
inmut doubled = Concurrent.each(values, (v: Int32): Int32 => {
    Timer.sleep(1ms);
    return v * 2;
}, 2);
println(doubled);
```

<!-- zirk:output -->
```text
[2, 4, 6, 8]
```

<!-- zirk:reject E0612 -->
```zirk
inmut values: List<Int32> = [1, 2];
inmut doubled = Concurrent.each(values, (v: Int32): Int32 => v * 2, 2);
```

## First result

`Concurrent.of(...)` takes lambdas; `first()` returns the first to succeed.
`within(duration)` before it raises `TimeoutError`. `all()` is not available.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut winner = Concurrent.of(
    (): Int32 => {
        Timer.sleep(30ms);
        return 1;
    },
    (): Int32 => 2,
).first();
println(winner);
```

<!-- zirk:output -->
```text
2
```

## CPU work

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut::strict values: List<Int32> = [1, 2, 3, 4, 5];
inmut squares = Parallel.each(values, (v: Int32): Int32 => v * v);
println(squares.parallel.reduce(0, (total: Int32, v: Int32): Int32 => total + v));

fn compute(): Int32 { return 42; }
println(Thread.run(compute));

mut counter: Mutex<Int32> = Mutex(4);
inmut before = counter.with((view: Int32): Int32 => {
    inmut old = view;
    view = 8;
    return old;
});
println(before);
```

<!-- zirk:output -->
```text
55
42
4
```
