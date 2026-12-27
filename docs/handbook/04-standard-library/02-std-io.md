# `std.io`

`std.io` is the synchronous standard-stream package. It publishes the `stdin`,
`stdout`, and `stderr` modules as ordinary Zirk source modules.

```zirk
import { stdin, stdout, stderr } from std.io;

println("ready"); // opened from stdout
stdout.println("explicit");
stderr.println("warning");
```

Importing a module opens its unique shared members. Explicit calls always use
`module.member`; `::` is only used to select a module in an import, for example
`import { println } from std.io::stdout;`.

## Output

Both `stdout` and `stderr` provide:

```zirk
trait Stringifiable {
    to_string(): String { return "<Value>"; }
}
fn print(...args: Stringifiable): Void;
fn println(...args: Stringifiable): Void;
fn flush(): Result<Void, IoError>;
```

`print` emits no line ending and `println` emits exactly one platform line
ending. Arguments are rendered left-to-right, joined by one space, and preserve
call order. `stdout` and `stderr` have separate destinations. `print()` emits
nothing; `println()` emits only a line ending.

### Buffering

On a terminal, every completed line is visible at once. When standard output is
a file or a pipe, it is written in 8 KiB blocks, and whatever is pending is
delivered:

- on `stdout.flush()`;
- before every write to standard error, so both keep program order;
- before reading standard input and before a permission prompt;
- when the program waits for a timer, the network, or background work;
- when the program ends: normally, with an uncaught exception, with a fatal
  runtime error, or at the shutdown deadline (bounded to 100 ms there, so a
  stalled reader cannot postpone it).

A server that logs to a pipe therefore delivers its lines each time it goes
idle. One that never waits delivers them block by block: call `stdout.flush()`
after a line that must be seen immediately. An ending program waits at most one
second for another thread that is still writing, which may be stuck on a reader
that stopped reading; the last write itself waits for a slow reader like any
other write. Pending output is lost when that wait expires, if the process is
killed by a signal it does not handle (such as `SIGKILL`) or crashes
in native code, and native code that writes to the descriptor directly is not
ordered with it.

`Stringifiable` is a real standard trait: every value-producing type satisfies
it automatically and receives a base `to_string()` implementation. A class may
replace that implementation, but must declare `#override`, just as when it
replaces any trait method with a body.

`print` and `println` are implemented in the bundled Zirk source: each one
calls `arg.to_string()` through the trait while it composes the stream output
and delegates only the final single-text writes to the compiler runtime.
`read_line()` likewise is Zirk code that maps
`read_line_result()` into `String?`. Those runtime boundaries have no keyword
or callable name available to application packages.

```zirk
class Label {
    text: String;

    #override to_string(): String { return this.text; }
}
```

```zirk
stdout.print("count", 2); // count 2
stdout.println();
match stderr.flush() {
    Ok(_) => { },
    Error(error) => stdout.println(error),
}
```

## Input and outcomes

```zirk
enum IoError { Io, Decoding, Limit, EndOfStream }
enum ReadResult<T> { Value(value: T), End, Error(error: IoError) }

stdin.read_line(): String?;
stdin.read_line_result(): ReadResult<String>;
stdin.read_char(): ReadResult<Char>;
stdin.read_bytes(max: UInt64): ReadResult<Array<Byte>>;
stdin.read_exact(count: UInt64): Result<Array<Byte>, IoError>;
```

`read_line()` is the nullable convenience API: it removes `\n` or `\r\n`,
returns an empty string for an empty terminated line, and returns `null` at EOF
or when it cannot return text. Use `read_line_result()` when EOF, decoding, and
host errors must remain distinguishable.

```zirk
match stdin.read_line_result() {
    ReadResult.Value(line) => stdout.println(line),
    ReadResult.End => stdout.println("input completed"),
    ReadResult.Error(error) => stderr.println(error),
}
```

Text reads use strict UTF-8; invalid data reports `IoError.Decoding`.
`read_bytes(max)` reports `IoError.Limit` when its request exceeds the stream
bound. `read_exact(count)` returns `Error(IoError.EndOfStream)` when fewer than
`count` bytes remain.

## Targets and limits

Native programs use the process standard streams. The interpreter receives
bounded injected input and records ordered output events labelled `stdout` or
`stderr`. Browser execution captures those output events but rejects a
reachable stdin operation before execution; it never prompts, touches the DOM,
storage, or network to emulate input.

Terminal styling, cursor control, raw input, and progress displays are in
[`std.terminal`](02a-std-terminal.md). `std.io` never writes control sequences.

## Suspending operations

Each operation has a form that suspends only the calling task, with the same
outcomes and bounds:

| Operation | Result |
| --- | --- |
| `stdin.read_line_async()` | `String?` |
| `stdin.read_line_result_async()` | `ReadResult<String>` |
| `stdin.read_char_async()` | `ReadResult<Char>` |
| `stdin.read_bytes_async(max)` | `ReadResult<Array<Byte>>` |
| `stdin.read_exact_async(count)` | `Result<Array<Byte>, IoError>` |
| `stdout.write_async(text)`, `stderr.write_async(text)` | `Result<Void, IoError>` |
| `print_async(...args)`, `println_async(...args)` | `Void` |
| `flush_async()` | `Result<Void, IoError>` |

Synchronous and suspending reads share one buffer and are answered in the order
they were requested. A cancelled read takes nothing: input that arrives later
goes to the next read, including the first part of a line. A synchronous read
made while suspending reads wait is answered after them.

Output to one stream keeps its order: a synchronous write waits for the
suspending writes queued before it. Cancelling a task that waits for a write
ends the wait; the text is still written, in order. `write_async` writes the
text as it is, without a line ending.

```zirk
concurrent {
    inmut reader: Job<String?> = spawn stdin.read_line_async();
    stdout.println_async("waiting for input");
    inmut line: String? = reader.wait();
}
stdout.println(line ?? "no input");
```

In the browser, the suspending output operations run like the synchronous ones,
and a reachable read is rejected before execution.

---

**Previous:** [← Common API Contracts](01-common-api-contracts.md) · **Next:** [std.terminal →](02a-std-terminal.md)
