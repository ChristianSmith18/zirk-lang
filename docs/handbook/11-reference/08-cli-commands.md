# CLI Commands

| Command | Purpose |
| --- | --- |
| `new`, `init` | Create or initialize a project |
| `run`, `build`, `check` | Execute, produce artifacts, or analyze only |
| `watch` | Run, and start again on every change |
| `test`, `bench` | Run correctness or performance suites |
| `format`, `lint` | Canonical formatting and static analysis |
| `prepare` | Audit permissions, targets, and publication |
| `add`, `remove`, `install`, `update` | Manage and lock dependencies |
| `package create`, `package verify` | Build and validate local deterministic `.zpkg` v1 artifacts |
| `publish`, `yank`, `unyank`, `doc` | Publish signed immutable packages; yank or restore a version with `PACKAGE@VERSION`. Local/Git and loopback HTTPS fixtures cover client behavior; independently hosted HTTPS interoperability and `doc` generation remain unverified/unavailable |
| `permissions inspect`, `diff`, `revoke`, `history` | Inspect and manage signed external consent of a project |
| `permissions approve`, `inspect`, `export`, `revoke`, `history` | The same for a [compiled program](../03-projects/14-permission-approval-and-audit.md#a-compiled-program) |
| `cache show`, `clean` | Inspect or remove reusable artifacts without affecting correctness |

Commands provide deterministic output and `--json` where automation requires
it. `--dry-run` resolves and displays a plan without executing build/runtime
code. `check` stops before LLVM. CI never prompts, and `build` never treats a
manifest edit as permission consent.

## Running while you edit: `watch`

`zirk watch [FILE]` builds and runs the project, or one source file, and does it
again each time one of its files is saved. It is available on macOS and Linux.

- A program that does not build shows its errors, and the previous version keeps
  running.
- On macOS, an HTTP server can receive a change while it runs, and keeps what it
  holds in memory. The next section says which changes.
- Any other change starts the program again. The previous one receives the signal
  of a request to end and has five seconds to finish. What it held in memory is
  lost.
- If the program ends by itself, the command waits for the next change.
- Permissions are those of `zirk run`, and are asked for in the same way.
- Saving a change that only touches comments and moves nothing builds nothing.
- The program is built without optimization. Measure speed with
  `zirk build --release`.

Changing the inside of a function is the fastest case, because the rest of the
program is kept from the previous build. The options are `--restart`, `--json`
and `--color=CHOICE`. Ctrl-C ends the program and the command.

### Changes that a server receives while it runs

`zirk watch` replaces the code of a function when that function only runs to
answer requests, such as the body of a handler, of a method it calls, or of the
method of a guard that receives the request. The next
call runs the new code, and a call in progress finishes with the code it
started with. Objects and connections stay as they are.

The server starts again, and the command says why, when the change would do
nothing or would not fit what is in memory:

- a function that also ran before the server answered, such as the constructor
  of a service or the function that registers the routes;
- a field, a type, a global, a signature, or a closure;
- a middleware, or a handler written as a function inside another one;
- `.env`, or another file of the project directory whose name ends in `.env` or
  starts with `.env.`, since programs read them when they start;
- the permissions of the project, when the server would have fewer than it has.
  What you approve while it runs does not start it again.

Use `--restart` to start the server again on every change, for example when
what it holds in memory was made by the code you are correcting.

## Query commands: `info` and `api`

Both commands answer from the compiler without an editor. They read sources
only: nothing is built, run, or modified, and no permission is requested.
Positions are the ones diagnostics report: one-based lines and one-based
columns counted in Unicode characters.

| Command | Answer |
| --- | --- |
| `zirk info FILE:LINE:COLUMN` | The symbol at a position: kind, type, signature, documentation, and definition |
| `zirk info FILE:LINE:COLUMN --references` | The same, plus its references in the loaded program |
| `zirk info FILE --routes` | Which HTTP routes may run on several threads, and what keeps each of the others on one |
| `zirk api TARGET [NAME]` | The public API of a source file, a project directory, a dependency of the current project, or a standard-library package such as `std.path`; `NAME` keeps one declaration and its members |

Add `--json` for one JSON object on standard output. The line and column of
`info` are read from the right, so a path may contain colons. Diagnostics in an
analyzable file do not make either command fail. A missing file, a malformed
position, an unknown target or name, or sources that cannot be analyzed exit
with status 1.

`info` answers `no name at ...` on white space, comments, keywords, literals,
punctuation, and positions past the end of a line or file. The compiler does not
yet index every name: members of built-in types, such as `numbers.length` and
`Int32.parse(text)`, are among those it omits. A constructor call such as
`Point(1)` resolves to the `construct` that was selected, or to the class when
it declares none. For an omitted name `info` says that it is not indexed there, and
JSON gives it as `unindexedName` with a `null` symbol. That does not mean the
name is unknown to `zirk check`.

`api` quotes declarations as written, so members that only a decorator generates
are not listed. A type built into the compiler, such as `List` in
`std.collections`, is marked as such; no source declares its members, so none
are listed although the type has them.

Both readable forms print control, separator, and invisible characters taken
from sources as visible escapes such as `\u{1b}`, and a backslash as `\\`. JSON
keeps the real values.

### Example

<!-- example: geometry.zrk -->
```zirk
/// The area of a square.
share fn square(side: Int32): Int32 {
    return side * side;
}

fn main(): Void {
    inmut area: Int32 = square(3);
}

main();
```

The paths in these answers are shortened to `/project`; real output has the full
path of each file.

<!-- example: zirk info geometry.zrk:7:25 -->
```text
function square
  fn square(side: Int32): Int32
defined at /project/geometry.zrk:2:10
  /// The area of a square.
```

<!-- example: zirk info geometry.zrk:7:25 --json -->
```json
{
  "version": 1,
  "position": {
    "file": "/project/geometry.zrk",
    "line": 7,
    "column": 25
  },
  "symbol": {
    "name": "square",
    "kind": "function",
    "type": "fn(side: Int32): Int32",
    "typeAtPosition": null,
    "signature": "fn square(side: Int32): Int32",
    "documentation": "The area of a square.",
    "standardLibrary": false,
    "definition": {
      "file": "/project/geometry.zrk",
      "line": 2,
      "column": 10
    }
  },
  "unindexedName": null,
  "diagnostics": []
}
```

A route may run on several threads when everything it does is known to the
compiler, needs no console, file, connection, task, or lock, and touches no
shared value that the program changes. When the compiler cannot tell, it says
that the route needs one thread. A file with errors gives no answer. Whether a
server sends a route to other threads also depends on [how long it takes to
answer](../04-standard-library/12-std-http.md#routes-on-several-threads).

```text
Get /health (/project/server.zrk:20:9): may run on several threads
Get /visit (/project/server.zrk:21:9): needs one thread
  /project/server.zrk:21:145: it changes `visits`, which other requests share
A server sends a route that may to other threads only while it takes long to answer.
```

<!-- example: zirk api geometry.zrk -->
```text
/// The area of a square.
share fn square(side: Int32): Int32
  at /project/geometry.zrk:2:10
```

<!-- example: zirk api geometry.zrk --json -->
```json
{
  "version": 1,
  "target": "geometry.zrk",
  "declarations": [
    {
      "name": "square",
      "kind": "function",
      "module": null,
      "signature": "share fn square(side: Int32): Int32",
      "documentation": "The area of a square.",
      "location": {
        "file": "/project/geometry.zrk",
        "line": 2,
        "column": 10
      },
      "compilerProvided": false,
      "members": []
    }
  ],
  "diagnostics": []
}
```

### JSON fields

Every answer has `version`, currently `1`. Adding a field keeps the version;
changing or removing one raises it. A position is an object with `file`, `line`,
and `column`. An unknown value is `null`.

| `info` field | Content |
| --- | --- |
| `position` | The position that was asked about |
| `symbol` | `null`, or the object below |
| `unindexedName` | A name at the position that the compiler does not index, or `null` |
| `references` | Only with `--references`: positions, each with a `role` (`read`, `write`, `call`, `member read`, `member call`, `import`, `type use`) |
| `diagnostics` | Objects with `severity`, `code`, `message`, and `location` (a position or `null`) |

| `symbol` field | Content |
| --- | --- |
| `name`, `kind` | The declared name and what it is |
| `type` | The declared type as the checker renders it, or `null` |
| `typeAtPosition` | The type at this occurrence when it differs, such as a narrowed union; otherwise `null` |
| `signature` | The declaration in one line, or `null` |
| `documentation` | The `///` comment of the declaration, or `null` |
| `standardLibrary` | Whether the standard library declares it |
| `definition` | The position of the declared name |

`api` answers have `target`, `diagnostics`, and `declarations`, sorted by name.
Each declaration has `name`, `kind`, `signature`, `documentation`, `location`,
`members` (in source order), `compilerProvided`, and `module`: the import path
inside a standard-library package, or `null`. A method that omits its return type shows
the inferred one, or `<unknown>` if the compiler could not infer it.

---

**Previous:** [← Diagnostic Codes](07-diagnostic-codes.md) · **Next:** [ Target Matrix](09-target-matrix.md)
