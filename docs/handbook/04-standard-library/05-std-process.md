# `std.process`

`std.process` starts programs without invoking a shell, captures their results
and ends every child it started. The executable and its arguments are always
separate.

> **Availability:** delivered for native programs on macOS and Linux. On Windows
> every start answers `ProcessError.Unsupported`, and the browser interpreter
> does not run programs that use this package. Pipes between programs, file
> redirection, `detach`, `inherit_environment()` and `Shell.run` are specified
> but not implemented.

## Commands and results

```zirk
import { stdout } from std.io;
import { println } from std.io::stdout;
import { Process, ProcessError, ProcessResult } from std.process;

fn show(result: Result<ProcessResult, ProcessError>): Void {
    match result {
        Ok(ended) => stdout.print(ended.stdout_text_lossy());
        Error(_) => println("git did not run");
    };
}

show(
    Process.command("git")
    .args(["status", "--short"])
    .capture()
    .timeout(5s)
    .run(),
);
```

`Process.run(program, arguments)` runs a program with this program's input,
output and error, and `Process.spawn(program, arguments)` starts it and returns
the running child. `Process.command(program)` builds the same with options:

| Method | Effect |
|--------|--------|
| `arg`, `args` | add arguments, each passed as written |
| `env(name, value)` | set a variable for the child |
| `clear_environment()` | give the child only the variables set with `env` |
| `current_directory(path)` | run in that directory |
| `null_input()` | the child reads no input |
| `capture()` | keep standard output and error, up to 1 MiB each |
| `capture_limit(bytes)` | the same with another limit per stream |
| `timeout(duration)` | end the child if it runs longer |
| `run()` | start and wait |
| `spawn()` | start and return a `ChildProcess` |

`run` waits without blocking other tasks. A nonzero exit is a result, not an
error: `ProcessResult` has `success`, `exit_code` (null when a signal ended the
program), `signal`, the captured bytes in `stdout` and `stderr`, `stdout_text()`
and `stderr_text()`, which fail with `InvalidEncoding` for bytes that are not
text, and their `_lossy` forms.

`ProcessError` is `PermissionDenied`, `NotFound`, `InvalidArgument`,
`StartFailed`, `TimedOut`, `OutputLimit`, `InvalidEncoding`, `Unsupported` or
`Closed`. A child that passes its time or output limit is ended.

## Managed children

Only this package builds `ChildProcess` and `ProcessResult`. `spawn()` returns
a `ChildProcess`, a resource, with `wait()`,
`terminate()` (asks it to end), `kill()` and `close()`:

```zirk
import { println } from std.io::stdout;
import { Process } from std.process;

match Process.command("sleep").arg("1").spawn() with child {
    Ok(child) => {
        match child.wait() {
            Ok(ended) => println(ended.success);
            Error(_) => println("could not wait");
        };
    }
    Error(_) => println("could not start");
};
```

Closing a child that still runs asks it to end and returns; the runtime kills
it if it is still there after two seconds, and reaps it. No task waits for
that, and a program that ends first kills it then. Closing happens when the `with` scope is left, also by cancellation or a
failure. A child that is never closed is ended when the task that started it
ends, and no child outlives the program. Processes the child itself started are
not ended.

## Permissions

Starting a program needs `process.execute` in `requires` and the user's consent
for exactly what runs. The program name is resolved once, through `PATH` or
relative to the working directory, to the file it stands for; consent names that
file, each argument and the directory it runs in, and that file is what starts:

```text
{"argv":["/usr/bin/git","status","--short"],"directory":"/home/ana/project"}
```

Variables set with `env` and `clear_environment()` are part of the consent too.
Values are shown, except where the name says the value is a secret or an
approval holds it under `secrets.read`: then the question says it is hidden. The
user and password of a URL are masked. Another value asks again either way. Without consent the result is `PermissionDenied` and nothing is started.
A program reached through a symbolic link runs under the name of the file the
link points to. A script needs a `#!` line. On macOS, and for scripts on any
system, approval covers the file at that path.

## Environment and descriptors

A child gets `PATH`, `HOME`, `TMPDIR`, `TZ`, the locale variables (`LANG`,
`LANGUAGE`, `LC_*`) and the terminal ones (`TERM`, `COLORTERM`, `NO_COLOR`),
plus those set with `env`. Names starting with `ZIRK_` are refused. It gets the
three standard streams and no other descriptor.

## Shell execution

No command API interprets quotes, globbing, redirection, substitutions or shell
metacharacters. A shell API is a separate capability, `process.shell`, and is
not implemented.

---

**Previous:** [← std.path](04-std-path.md) · **Next:** [ std.text](05a-std-text.md)
