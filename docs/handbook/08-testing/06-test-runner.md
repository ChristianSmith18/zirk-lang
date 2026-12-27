# Test Runner

`zirk test` finds `*.spec.zrk` and `test/*.e2e.zrk` under the project of the
current directory, compiles each file, and runs it as its own process. It is
available on Unix hosts. Nothing it compiles is written into the project or
into `zirk build` output.

```bash
zirk test                       # unit and end-to-end files (`--all`)
zirk test --unit                # or --e2e
zirk test --file test/users.spec.zrk
zirk test --tag database --seed 481516 --jobs 4
zirk test --report json         # human (default), json, junit
zirk test --update-snapshots    # write missing and changed snapshots
```

`--file` selects one file and `--tag`, which may repeat, the cases that declare
one of the tags. `--seed` shuffles the order cases run in within each file, the
same way for the same seed, keeping the cases of a suite together; without it
they run in declaration order. Reports
list files by path and cases in declaration order. `--jobs` bounds how many
files run at once and defaults to the available parallelism. Selecting no test
is reported as such and exits with status 0.

Each case ends as `passed`, `failed` (an assertion, an uncaught throwable or a
returned `Error`), `permission_denied`, `crashed` or `timed_out`.
`permission_denied` means the runtime refused an operation and the case ended by
throwing or returning that permission error. A failed assertion is always
`failed`. Every status lists the operations the case was refused, up to the
first 100, and counts the rest.

A case may run for 60 seconds unless it
declares `timeout:`, and so may `@before_all` and `@after_all`. After a crash or a timeout the file is started again for
the cases that have not run, so `@before_all` of their suite runs again; no
case runs twice, and the processes a test
started are ended with it. Standard output and error are reported with the case
that wrote them.

| Exit status | Meaning |
|---|---|
| 0 | every selected case passed |
| 1 | a case or a test file failed |
| 2 | invalid arguments, or a test file that does not compile |
| 3 | the runner could not do its work |

Tests get the permissions the project has been granted and nothing more.
Standard input is closed, so a missing permission is refused without asking.

Suites, hooks, fixtures, parameterized cases and snapshots are described in
[`std.testing`](../04-standard-library/15-std-testing.md).

---

**Previous:** [← Concurrent Test Safety](05-concurrent-test-safety.md) · **Next:** [ Benchmarks](07-benchmarks.md)
