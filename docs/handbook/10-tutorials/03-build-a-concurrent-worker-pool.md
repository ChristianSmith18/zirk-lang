# Build a Concurrent Worker Pool

Zirk has no standalone `worker` primitive. This tutorial composes a bounded
channel and spawned tasks inside one `concurrent` block.

```zirk
import { println } from std.io::stdout;

fn worker(jobs: Channel<Int32>, results: Channel<Int64>): Void {
    mut job: Int32? = jobs.receive();
    while job != null {
        inmut value: Int64 = Int64(job);
        results.send(value * value);
        job = jobs.receive();
    }
}

fn produce(jobs: Channel<Int32>, count: Int32): Void {
    for mut job: Int32 = 0; job < count; job ++ {
        jobs.send(job);
    }
    jobs.close();
}

fn main(): Void {
    mut jobs: Channel<Int32> = Channel(4);
    mut results: Channel<Int64> = Channel(4);
    mut total: Int64 = 0;
    concurrent {
        for mut id: Int32 = 0; id < 3; id ++ {
            spawn worker(jobs, results);
        }
        spawn produce(jobs, 10);
        for mut received: Int32 = 0; received < 10; received ++ {
            total = total + (results.receive() ?? 0);
        }
    }
    println(total);
}
main();
```

The program prints `285`, the sum of the squares of 0 to 9. The bounded input
provides backpressure: `produce` waits while four jobs are queued. `close` ends
each worker's loop, because `receive` then answers `null`, and the `concurrent`
block returns only when every spawned task has finished. Results arrive in the
order the workers finish, so this program only adds them.

Do not share an unsynchronized result list between workers. Either send owned
results through a channel or use synchronization-aware state. Test one worker,
more workers than jobs, and channel closure. See
[Structured Concurrency](../02-handbook/18-concurrency/README.md).

## Completion contract

- **Prerequisites:** tasks, channels, and `concurrent` blocks.
- **Expected success:** exactly one result per job.
- **Failure recovery:** a task that fails makes the `concurrent` block fail.
- **Next:** apply structured tasks to an [HTTP service](04-build-an-http-service.md).

---

**Previous:** [← Build a File Processor](02-build-a-file-processor.md) · **Next:** [ Build an HTTP Service](04-build-an-http-service.md)
