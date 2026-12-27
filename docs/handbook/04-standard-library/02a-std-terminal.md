# `std.terminal`

`std.terminal` controls the terminal behind the standard streams: capabilities,
styled text, cursor and screen, raw input, and progress displays. It is separate
from [`std.io`](02-std-io.md), which never writes control sequences. It needs no
capability.

```zirk
import { stdout } from std.io;
import { Color, StandardStream, Style, Terminal } from std.terminal;

stdout.println(Style().bold().fg(Color.Green).apply("ready").render(StandardStream.Stdout));
stdout.println(Terminal.is_terminal(StandardStream.Stdin));
```

## Capabilities

`StandardStream` is `Stdin`, `Stdout`, or `Stderr`. Queries change nothing.

| Operation | Result |
| --- | --- |
| `Terminal.is_terminal(stream)` | `Boolean` |
| `Terminal.color_level(stream)` | `ColorLevel`: `Plain`, `Basic` (16 colors), `Ansi256`, `TrueColor` |
| `Terminal.size(stream)` | `TerminalSize?` with `columns` and `rows` |

A stream that is not a terminal reports `Plain` and a `null` size. A non-empty
`NO_COLOR`, or `TERM=dumb`, also gives `Plain`. `COLORTERM=truecolor` or
`24bit` gives `TrueColor`; a `TERM` containing `256color` gives `Ansi256`.

## Styles

`Style()` is immutable. `bold`, `dim`, `italic`, `underline`, `reverse`, and
`strikethrough` add attributes; `fg(color)` and `bg(color)` set colors. `Color`
is `Default`, the eight basic colors and their `Bright` forms,
`Indexed(index)` for the 256-color palette, or `Rgb(red, green, blue)`.

`style.apply(text)` returns a `StyledText`:

| Member | Result |
| --- | --- |
| `render(stream = StandardStream.Stdout)` | the text styled for that stream, with color reduced to its level |
| `plain()`, `to_string()` | the text without any style |

A `Plain` destination gets no control sequences at all. Because the text form of
a `StyledText` is plain, printing or storing it directly never emits them; call
`render` with the stream you write to.

Control characters in the content, other than line feed and tab, are always
written as visible escapes such as `\u{1b}`, so styled external content cannot
drive the terminal.

## Cursor and screen

`Cursor.move_to(column, row)` (zero based), `up`, `down`, `right`, `left`
(by a count), `hide`, `show`, `save`, `restore`, and `Screen.clear_line`,
`clear`, `enter_alternate`, `leave_alternate`. Each takes an optional `stream`
(default `Stdout`) and returns `Result<Void, TerminalError>`. On a stream that
is not a terminal the error is `NotATerminal` and nothing is written.

A hidden cursor and the alternate screen are undone when the program ends.

## Raw input

`RawMode.enter()` returns `Result<RawMode, TerminalError>`: `NotATerminal` when
standard input is not one, `Busy` when raw mode is already active. `RawMode` is a
resource; take it with `match with`:

```zirk
import { stdout } from std.io;
import { Key, RawMode } from std.terminal;

match RawMode.enter() with mode {
    Ok(mode) => {
        match mode.read_key() {
            Ok(event) => match event.key {
                Key.Character(value) => stdout.println(value);
                Key.Escape => stdout.println("escape");
                _ => stdout.println("another key");
            };
            Error(error) => stdout.println(error.to_string());
        };
    }
    Error(error) => stdout.println(error.to_string());
}
```

While it is active, input is delivered as it is typed, without echo, and Ctrl-C,
Ctrl-Z, and Ctrl-S arrive as keys instead of signals. Output is unaffected.

`read_key()` and the suspending `read_key_async()` return
`Result<KeyEvent, TerminalError>`. A `KeyEvent` has `key`, `control`, `alt`,
and `shift`. `Key` is `Character(value)`, `Enter`, `Tab`, `Backspace`,
`Escape`, `Up`, `Down`, `Left`, `Right`, `Home`, `End`, `PageUp`, `PageDown`,
`Insert`, `Delete`, `Function(number)`, or `Unknown(sequence)` for a sequence
that is incomplete or not recognized. A lone Escape is reported after 50 ms
without more input. The end of input is `TerminalError.EndOfInput`.

The previous mode is restored when the resource closes (including on a thrown
error or a cancelled task), when the program exits or stops on a fatal error,
and on an interrupt, termination, hang-up, quit, or abort signal. A process that
is killed (`SIGKILL`) or crashes on a memory fault cannot restore it; `reset`
repairs the terminal. A consent prompt temporarily returns to line mode.

## Progress

`Progress.start(total: UInt64? = null, label: String = "", stream = StandardStream.Stderr)`
returns `Result<Progress, TerminalError>`, a resource. A `null` total means
the amount of work is unknown.

| Member | Effect |
| --- | --- |
| `advance(amount = 1)`, `set(position)` | move; redraws at most ten times a second |
| `println(line)` | write a whole line above the display |
| `finish()` | write the completion line once; later updates do nothing |
| `close()` | remove an unfinished display |

Each returns `Result<Void, TerminalError>` (`close` returns the resource error).
On a stream that is not a terminal there are no control sequences and no
redraws: only the `println` lines and one completion line, `label: 3/3` or
`label: 7 done`.

## Targets

Linux and macOS are supported. The Windows implementation is type-checked but
has not been run on Windows. In the browser, styled text renders plain,
capability queries report no terminal, progress writes its lines, and a program
that reaches `Terminal.size`, cursor or screen control, or raw input is rejected
before execution.

---

**Previous:** [← std.io](02-std-io.md) · **Next:** [std.fs →](03-std-fs.md)
