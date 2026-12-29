# `std.fs`

`std.fs` provides bounded file reads and writes, managed file and directory
resources, progressive operations, and advanced directory, link, temporary,
lock, watcher, and asynchronous APIs. The package remains `std.fs::fs`; paths
are values from `std.path::path`.

```zirk
import { File, OpenOptions, Encoding } from std.fs::fs;
import { Path } from std.path::path;

mut result = File.read_text(Path.of("input.txt"), 1048576, Encoding.Utf8);
mut output = File.write_text(Path.of("output.txt"), "processed");
```

Each operation returns a typed `Result`; filesystem errors are ordinary values
that callers can match. Denied access emits a runtime warning with the
requesting application or dependency and the exact path. The failure can be
handled without terminating unrelated code. The runtime stores exact resource
consent separately from `.zkinit`; the manifest's single `requires` list names
`filesystem.read`, `filesystem.write`, and the narrower `filesystem.metadata`
capability. A full read grant also allows metadata inspection for the same
exact path; metadata consent never allows reading file contents.

## Path and permission boundary

`Path` is lexical until `absolute()` or `canonicalize()` is called. Filesystem
operations resolve the effective path and authorize that canonical resource.
They open relative to an already-open parent directory and verify object
identity before using the file. Opening a path that is a symbolic link resolves
it first, so the target is what needs approval; on Unix the final open does not
follow a link put in place after that check. The browser compiler rejects reachable filesystem calls
before execution; it never provides a virtual or ambient filesystem.

The runtime uses a 256-handle process ceiling. Read, write, or read/write modes
request their respective capability families; a handle opened for both modes
checks each operation independently.

## API reference

Paths are `Path` values. Every operation returns `Result<T, FileError>` unless
the table says otherwise; `T` is shown.

| `File` member | `T` | Notes |
| --- | --- | --- |
| `File.read_bytes(path, limit)` | `Array<Byte>` | |
| `File.read_text(path, limit, encoding = Encoding.Utf8)` | `String` | |
| `File.write_bytes(path, bytes)` | `Void` | |
| `File.write_text(path, text, encoding = Encoding.Utf8)` | `Void` | |
| `File.write_bytes_atomic(path, bytes)` | `Void` | |
| `File.write_text_atomic(path, text)` | `Void` | writes UTF-8 |
| `File.append_bytes(path, bytes)` | `Void` | |
| `File.append_text(path, text, encoding = Encoding.Utf8)` | `Void` | |
| `File.exists(path)` | `Boolean` | |
| `File.metadata_for(path)` | `FileMetadata` | |
| `File.set_readonly(path, readonly)` | `Void` | |
| `File.copy(source, destination, replace)` | `UInt64` | bytes copied |
| `File.move(source, destination, replace)` | `Void` | |
| `File.remove(path)` | `Void` | |
| `File.open(path, options)` | `File` | |
| `file.read(max_bytes)`, `file.read_exact(count)` | `Array<Byte>` | |
| `file.read_line()` | `FileLine` | `Line(text)`, `End`, or `Error(error)` |
| `file.write(bytes)` | `UInt64` | bytes written |
| `file.append(bytes)` | `Void` | needs an appending handle |
| `file.metadata()` | `FileMetadata` | |
| `file.lines()` | `Iterable<FileLine>`, not a `Result` | |
| `file.chunks(size)` | `Iterable<FileChunk>` | `Data(bytes)` or `Error(error)` |
| `file.lock_shared()`, `file.lock_exclusive()` | `FileLock` | wait; `close()` releases |
| `file.try_lock_shared()`, `file.try_lock_exclusive()` | `FileLock` | `WouldBlock` instead of waiting |

A handle holds one lock at a time: a second lock request on a handle that
already holds one returns `WouldBlock`.

`FileMetadata` has `size()`, `is_file()`, `is_directory()`, `is_symlink()`,
`is_readonly()`, and `modified_unix_ms()`, `accessed_unix_ms()`,
`created_unix_ms()`, which are `UInt64?`.

| `Directory` member | `T` | Notes |
| --- | --- | --- |
| `Directory.create(path)`, `create_all(path)` | `Void` | |
| `Directory.entries(path)` | `DirectoryEntries` | iterable resource |
| `Directory.walk(path, max_depth, max_entries)` | `DirectoryWalker` | iterable resource |
| `Directory.is_empty(path)` | `Boolean` | |
| `Directory.size(path, max_depth, max_entries, max_bytes)` | `UInt64` | |
| `Directory.copy(source, destination, replace, max_depth, max_entries)` | `Void` | |
| `Directory.move(source, destination, replace)` | `Void` | |
| `Directory.remove(path)` | `Void` | empty directories only |
| `Directory.remove_all(path, max_depth, max_entries)` | `Void` | |
| `Directory.watch(path, recursive = false, queue_capacity = 256)` | `FileWatcher` | |

Iterating entries yields `DirectoryEntry`: `Item(path: String, kind:
DirectoryEntryKind)`, `End`, or `Error(error)`. `next_entry()` returns one
directly. `FileWatcher.next()` returns a `FileWatchEvent`: `Created(path)`,
`Modified(path)`, `Removed(path)`, `Renamed(path)`, `Overflow`, `Closed`, or
`Error(error)`, with `String` paths.

| `Link` and `Temporary` member | `T` | Notes |
| --- | --- | --- |
| `Link.create(target, destination, kind)` | `Void` | `LinkKind.File` or `LinkKind.Directory` |
| `Link.is_link(path)` | `Boolean` | |
| `Link.read_target(path)` | `Path` | |
| `Temporary.file(parent)`, `Temporary.directory(parent)` | `TemporaryPath` | created inside `parent` |

`Link.create` stores `target` as written, so a relative target resolves from
the directory that holds the link, not from the working directory.

A `TemporaryPath` is a resource: `path()` returns `Result<Path, FileError>`,
`close()` removes the file or tree, `release()` keeps it, and `is_closed()`
reports which happened. `close()` and `release()` return
`Result<Void, FileResourceError>`.

## Asynchronous file and directory operations

Methods ending in `_async` suspend the current Zirk task while the host
operation runs through the runtime's bounded managed-blocking pool. They do not
occupy the cooperative executor while waiting. The filesystem shares the
process-wide ceiling of 64 managed workers and a FIFO queue capped at 1,024
jobs; admission applies cooperative backpressure instead of creating extra
threads or an unbounded queue.

Every file, directory, link, temporary, and watcher operation that can block
has a sibling with the `_async` suffix, the same parameters, and the same
result:

- `File`: `read_bytes`, `read_text`, `write_bytes`, `write_text`,
  `write_bytes_atomic`, `write_text_atomic`, `append_bytes`, `append_text`,
  `open`, `exists`, `metadata_for`, `set_readonly`, `copy`, `move`, `remove`;
  an open file adds `read`, `read_exact`, `read_line`, `write`, `append`, and
  `metadata`.
- `Directory`: `entries`, `walk`, `create`, `create_all`, `is_empty`, `size`,
  `copy`, `move`, `remove`, `remove_all`, `watch`, and `next_entry`.
- `Link`: `create`, `is_link`, `read_target`.
- `Temporary`: `file`, `directory`, and `close` on the returned path. Only the
  current user can access what it creates.

Native targets also provide `lock_shared_async`, `lock_exclusive_async`, and
`FileWatcher.next_async`.

These methods retain the same typed `Result`, path authorization, and size
bounds as their synchronous counterparts. Cancellation removes work that has
not started, which then has no effect. A host operation already in progress is
joined and reports what it actually did; cancellation does not imply that a
partially completed write or directory tree operation was rolled back.
`File.copy_async` is the exception: it stops between blocks and publishes
nothing. Async lock waiters recheck operation authority while
retrying, and watcher wait cancellation unregisters the waiter.

```zirk
match File.read_text_async(Path.of("input.txt"), 1048576) {
    Ok(text) => process(text);
    Error(error) => report(error);
}
```

## Bounded reads and managed files

Whole-file reads require a caller limit and also enforce a hard 64 MiB ceiling.
They check metadata before allocation and enforce the ceiling while consuming
the stream, so a file that grows during reading cannot exceed the limit.

```zirk
match File.open(Path.of("input.txt"), OpenOptions.read_only()) with file {
    Ok(file) => {
        mut first = file.read_line();
        mut block = file.read(65536);
    }
    Error(error) => report(error);
}
```

`File` implements `Resource<FileResourceError>`. `match with` closes a
successfully acquired resource at the managed scope boundary. Explicit `close()`
is also available and idempotent; `is_closed()` reports handle state. The
resource does not close merely because it becomes unreachable.

`OpenOptions` is immutable. It offers `none`, `read_only`, `write_only`,
`read_and_write`, `appending`, and `creating_new`; `with_read`, `with_write`,
`with_append`, `with_create`, `with_create_new`, and `with_truncate` return new
values. Empty access modes, conflicting creation modes, append-plus-truncate,
and creation/truncation without write access return `FileError.InvalidOptions`.
`create_new` uses the operating system's exclusive create operation, so only one
of two competing callers can create the same file.

## Text, lines, and chunks

Text defaults to strict UTF-8. Explicit encodings are UTF-8, Latin-1, UTF-16LE,
and UTF-16BE. Invalid byte sequences return `FileError.Decoding`; byte APIs do
not decode or alter their contents. A whole-file read returns `FileError.Limit`
if the requested limit or the hard ceiling is exceeded.

Progressive reads support `read(max_bytes)`, `read_exact(count)`, and
`read_line()`. Exact reads return `EndOfStream` when fewer bytes remain than
requested. `lines()` emits line values lazily; LF and CRLF terminators are
removed, an empty line is preserved, EOF ends iteration, and an error is
emitted once before iteration stops. A line is limited to 1 MiB. `chunks(size)`
emits byte arrays lazily and accepts chunk sizes up to 4 MiB. The iterators use
their parent handle and must remain within the lifetime of that managed file.

Reading by lines takes up to 64 KiB from a regular file at a time. This does not
change where the next operation on the handle starts: a read or a write after
`read_line()` continues after the last line returned.
Lines also see every change that the program itself makes to the file. If
another program rewrites the file while it is being read, lines may come from
the block read before the change. Taking a `FileLock` discards what was read
ahead, so programs that share a file under locks see each other's changes.

```zirk
match File.open(Path.of("events.log"), OpenOptions.read_only()) with file {
    Ok(file) => {
        for line in file.lines() {
            consume(line);
        }
    }
    Error(error) => report(error);
}
```

## Writes, append, and metadata

`write_bytes` and `write_text` create a missing file and replace all contents
of an existing file. They authorize `filesystem.write`; denied writes leave the
existing file untouched. Append operations use native append semantics and
preserve existing contents. Read authority does not grant write authority.

`metadata()` and `metadata_for(path)` expose immutable `FileMetadata` values:
size, whether the item is a regular file or directory, and an optional
modification time in Unix milliseconds. `exists(path)` is fallible so absence,
denial, and host failures remain distinct. These calls use exact-path
`filesystem.metadata` authority. A `filesystem.read` grant also satisfies that
check, while metadata-only consent does not authorize content reads.

Atomic byte/text replacement creates an exclusive temporary beside the target,
writes and syncs it, then renames it into place. A pre-publication failure keeps
the old target. The contract promises atomic visibility where the target's
rename semantics provide it; it does not promise durability across sudden power
loss.

## Copying, moving, and removing files

```zirk
mut copied = File.copy(Path.of("report.txt"), Path.of("backup.txt"), false);
mut moved = File.move(Path.of("backup.txt"), Path.of("archive.txt"), true);
mut removed = File.remove(Path.of("archive.txt"));
```

`File.copy(source, destination, replace)` returns the number of bytes copied.
It needs read authority for the source and write authority for the
destination. The content goes to a temporary file beside the destination and is
published only when complete, with the source's permission bits and without
set-user-ID or set-group-ID. A failed or cancelled copy leaves the destination
as it was. With `replace: false`, an existing destination yields
`AlreadyExists`, also when another process creates it during the copy.
Replacing a destination that is a link replaces the link, not its target.
Copying a file onto itself, through any spelling or link, yields `InvalidPath`
and keeps the content. A source that is a link or a directory, or a directory
destination, yields `WrongType`. If the process is killed, a `.zirk-tmp-` file
can remain beside an unchanged destination.

`File.move(source, destination, replace)` renames when both paths are on one
device. Across devices it copies and then removes the source. That fallback is
not atomic: if the removal fails, both files exist and the error is returned.
It needs write authority for both paths, plus read authority for the source
when it has to copy.

`File.remove(path)` removes one non-directory entry and needs write authority.
It removes a link, not its target.

## Windows behavior

Locks, watchers, temporary files and directories, moves without replacement,
and `Path.same_file` use the same operations, permissions, bounds, and errors
as on Unix. **This Windows behavior is type-checked for
`x86_64-pc-windows-msvc` but has not been run yet.**

- **Paths.** A component that Windows would rewrite or reinterpret is
  `InvalidPath`: a device name such as `NUL` or `COM1`, with or without an
  extension; a `:` (alternate data stream); a trailing dot or space; and the
  characters `< > " | ? *`. Device namespaces such as `\\.\` are rejected.
  Names that are not valid Unicode are `InvalidPath`.
- **Network shares.** Looking up a path on a share contacts its server, so a
  share that is not the current directory's and that no filesystem approval
  covers needs metadata approval first. Pipe, mailslot, and `IPC$` shares are
  `InvalidPath`.
- **Locks.** A lock covers one byte far past the file content, so it does not
  block reads or writes. It conflicts with other `std.fs` locks and with any
  program that locks a range including that byte. The waiting forms poll.
- **Watchers.** One watch covers the whole tree of a recursive watcher and does
  not look through junctions or symbolic links. It needs no `Overflow` when a
  directory is created, removed, or renamed; `Overflow` means changes were
  lost. A rename is reported as two `Renamed` events, old name then new. Event
  paths use `\`. Removing or moving the watched directory
  reports `Closed`.
- **Temporaries.** Each one is created with an access list that admits only the
  current user. `close` removes read-only entries and removes junctions and
  links without entering them. The directory that holds a temporary cannot be
  renamed or deleted while the temporary is open.
- **Moves.** A move with `replace: false` is one rename that fails if the
  destination exists. `Directory.move` with `replace: true` cannot replace an
  existing directory.

`FileError.Unsupported` remains only where the filesystem in use cannot give
the guarantee:

| Operation | Filesystem |
| --- | --- |
| `Temporary.file`, `Temporary.directory` | a volume without access control lists, such as FAT32 or exFAT |
| locks, watchers, moves without replacement | a filesystem or network server that does not implement the host call |

On every target, `Directory.copy` returns `Unsupported` for a tree that
contains a symbolic link or a special file.

## Errors and support boundary

`FileError` distinguishes invalid path/options, missing path, denied permission,
existing path, wrong type, closed handle, decoding failure, limits, premature
EOF, unsupported operation, and I/O failure. `FileResourceError` adapts close
failures to the language `Resource<E>` contract.

`FileError.Cancelled` reports that a filesystem operation stopped at a
cooperative cancellation safe point. `FileWatchEvent` distinguishes create,
modify, remove, rename, overflow, closure, and a typed `FileError`. Watch events
are best-effort and may be coalesced by the operating system. The queue holds
at most 256 events per watcher. Overflow means the consumer must rescan using
the same approved directory scope; it does not represent a complete history.
Recursive watches install bounded, non-following watches for each directory.
Creating a directory, starting with an existing descendant tree, or removing
or renaming a watched directory can introduce a gap, so the runtime emits
`Overflow` and the consumer should rescan. Symlink targets are not watched or
reported as descendants. Watchers are explicitly closeable and limited to 32
open resources per process and 1,024 watched directories per recursive watcher.

The implementation support matrix is:

| Capability | macOS ARM64 | Linux x86_64 | Linux ARM64 | Windows x86_64 | Browser |
| --- | --- | --- | --- | --- | --- |
| Bounded directory operations, links, metadata | Implemented | Implemented | Implemented | Implemented; 10 focused native filesystem E2Es passed in [Actions run 40260247485](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40260247485) | Unsupported |
| Single-file copy, move, remove | Implemented | Implemented | Implemented | Implemented; type-checked, not yet run | Unsupported |
| `Path.same_file` | Implemented | Implemented | Implemented | Type-checked, not yet run | Unsupported |
| Temporary files and directories | Implemented | Implemented | Implemented | Type-checked, not yet run | Unsupported |
| Synchronous advisory file locks | Implemented | Implemented | Implemented | Type-checked, not yet run | Unsupported |
| No-replace directory move | Implemented | Implemented | Implemented | Type-checked, not yet run | Unsupported |
| Directory watchers | Implemented; create/close E2E passed | Native Actions run [40259785377](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40259785377): 25 filesystem runtime tests and 20 filesystem CLI E2Es passed | Runtime and watcher E2E passed in ARM64 container | Type-checked, not yet run | Unsupported |
| Async file and directory iteration | Implemented; E2E covers sibling progress, typed errors, open/read/write/append | Native Actions run [40259785377](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40259785377): 25 filesystem runtime tests and 20 filesystem CLI E2Es passed | Runtime suite and 20 filesystem CLI E2E tests passed in ARM64 container | Focused native run [40260247485](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40260247485): 10 filesystem CLI E2Es (including async iteration) and 12 Windows runtime tests passed | Unsupported |
| Async advisory-lock and watcher waits | Implemented; contention and watcher E2E passed | Native Actions run [40259785377](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40259785377): 25 filesystem runtime tests and 20 filesystem CLI E2Es passed | Runtime suite and async lock/watcher E2E tests passed in ARM64 container | Type-checked, not yet run | Unsupported |

Watcher creation, recursive-symlink containment, denied consent, bounded
overflow, and close have focused macOS ARM64 tests. Linux ARM64 runtime and CLI
E2E results come from an ARM64 container. Native Linux x86_64 conformance in
Actions run [40259785377](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40259785377)
passed 25 filesystem runtime tests and 20 filesystem CLI E2Es.
Windows x86_64 `zirk-runtime` and its tests type-check for the MSVC target.
An earlier native focused run, made before Windows had locks, watchers,
temporaries, or no-replace moves, passed in [Actions run
40260247485](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40260247485):
10 filesystem CLI E2Es and 12 Windows runtime tests, including Windows path
grant matching, reparse-point checks, and the outcomes then unsupported. The
full Windows workspace suite was not part of that focused run. Browser
preflight rejects reachable filesystem effects before execution and is covered
by focused browser tests.

---

**Previous:** [← std.terminal](02a-std-terminal.md) · **Next:** [std.path →](04-std-path.md)
