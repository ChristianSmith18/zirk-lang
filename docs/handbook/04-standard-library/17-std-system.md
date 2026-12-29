# `std.system`

> **Availability:** delivered for native programs. The browser interpreter does
> not run programs that use this package. Shutdown signals are verified on
> macOS; the Windows console handler is not verified.

`std.system` exposes the small, portable part of the current process and target
platform that applications commonly need. It deliberately avoids exposing
runtime internals or fingerprinting data as ambient authority. Environment
variables belong to [`std.environment`](18-std-environment.md), child processes
to [`std.process`](05-std-process.md), and filesystem paths to
[`std.path`](04-std-path.md).

## Imports

```zirk
import { System, Platform, Signals, Signal } from std.system;
```

`System` contains current-process operations. `Platform` describes host and
target environments. The enums they use, `SystemError` and `exit` are imported
from the same package.

## Platform properties

The common platform properties are read-only values:

```zirk
stdout.println(Platform.os);
stdout.println(Platform.arch);
stdout.println(Platform.family);
stdout.println(Platform.path_separator);
stdout.println(Platform.line_separator);
stdout.println(Platform.executable_extension);
stdout.println(Platform.library_extension);
stdout.println(Platform.is_unix);
stdout.println(Platform.is_windows);
```

These describe the target. `os` is an `OperatingSystem` (`Linux`, `MacOS`,
`Windows`, `Android`, `iOS`, `FreeBSD` or `Unknown`), `arch` an `Architecture`
(`X86_64`, `AArch64`, `Wasm32` or `Unknown`), `family` a `PlatformFamily`
(`Unix`, `Windows`, `Wasm` or `Unknown`) and `abi` an `Abi` (`Gnu`, `Musl`,
`Msvc` or `Unspecified`). The extensions are written without the dot, and
`executable_extension` is empty where executables have none.

`family` describes broad path and system conventions, not feature availability.

## Host and target

Cross-compilation makes the machine running the compiler different from the
machine that will run the program:

```zirk
inmut build_machine = Platform.host;
inmut output_machine = Platform.target;

if build_machine.os != output_machine.os {
    stdout.println("cross-compiling");
}
```

Both descriptors expose `os`, `arch`, `family`, and `abi`. `host` is the
toolchain execution environment; `target` is the selected output environment.
Ordinary application code normally uses `target`. Build tooling must choose
deliberately and must not inspect the host to infer target behavior.

## Current process

The non-sensitive current-process surface is:

```zirk
System.process_id
System.arguments
System.executable
System.current_directory()
System.available_parallelism
```

`process_id`, `arguments`, `executable`, and `available_parallelism` are
read-only snapshots. `arguments` holds what follows the program's own name, and
`executable` is empty when the host does not give a path. `current_directory()` is an operation returning
`Result<Path, SystemError>` because the directory may have been removed, become
unavailable, or fail platform decoding. Changing the process-wide current
directory is excluded: libraries use explicit paths, while child commands use
`Process.command(...).current_directory(...)`.

`available_parallelism` is a scheduler hint and is never a promise of dedicated
physical cores. It respects container, affinity, and runtime restrictions where
the platform exposes them.

## Sensitive system information

Total memory, detailed CPU model, current user name, host name, device serials,
stable machine identifiers, hardware inventories, and similar fingerprinting
data are not freely exposed by `System` or `Platform`. A future or specialized
API may expose a necessary item through a narrowly scoped permission, returning
a typed denial when authority is absent.

Portable platform selection never requires those values. A library cannot use
`std.system` to silently build a device fingerprint.

## Ordered shutdown and immediate exit

Returning from `main` is the normal termination path. It lets root tasks finish,
resources close in reverse acquisition order, managed threads join, and output
flush within configured bounds.

`System.exit(code)` terminates immediately:

```zirk
import { System } from std.system;

if configuration_is_unrecoverable {
    System.exit(78);
}
```

The same operation can be imported directly:

```zirk
import { exit } from std.system;

exit(78);
```

Immediate exit is reserved for process boundaries and emergency command-line
paths. It does not promise ordinary structured cleanup, application `finally`
execution, or complete buffered output. Code that can return a status from
`main` should do so instead.

The compiler does not yet know that `exit` never returns, so a function that
returns a value still needs a `return` after the call.

## Shutdown signals

Native signal handlers cannot safely execute arbitrary Zirk callbacks. The
runtime translates supported termination signals into a task-aware event flow:

```zirk
import { stdout } from std.io;
import { Signals, Signal } from std.system;

fn watch_shutdown(): Void {
    for signal in Signals.shutdown_events() {
        match signal {
            Signal.Interrupt => stdout.println("interrupt requested");
            Signal.Terminate => stdout.println("termination requested");
        }
        // Clean-up goes here: this task is not cancelled yet.
    }
}
```

`Signal.Interrupt` maps to `SIGINT` or the platform equivalent;
`Signal.Terminate` maps to `SIGTERM` or its equivalent. Platform-only signal
numbers do not become portable enum cases.

The first shutdown signal marks the root supervisor as shutting down, cancels
root scopes, wakes cancellable waits, closes resources, joins managed threads,
flushes standard output within a bound, and exits. A second shutdown signal or
an exhausted shutdown deadline forces a controlled exit with status 124.
Signals less than 250 ms apart count as one.

The root supervisor keeps ownership of the shutdown. A task that is waiting in,
or running the body of, a loop over `shutdown_events()` receives the event and
is not cancelled until it asks for the next event (the flow then ends), until it
leaves the loop, or until the shutdown deadline runs out. Then it is cancelled
like every other task, so code after the loop should expect it. An observer
that never ends its body, or fails, does not change what happens to other tasks
and does not make the process wait longer than the deadline. Tasks started from
inside the body are not shielded.

Each loop receives the first signal once. A program without observers is
cancelled by the first signal. Installing native handlers or handling arbitrary
OS signals belongs to an explicit low-level, platform-specific API with
appropriate permissions.

## Errors and portability

`SystemError.Unavailable` and `SystemError.InvalidEncoding` report a current
directory that cannot be read, or that is not text. Portable enum cases and
property meanings remain stable.

---

**Previous:** [← std.reflect](16-std-reflect.md) · **Next:** [`std.environment` →](18-std-environment.md)
