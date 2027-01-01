# Capability requirements and runtime consent

Applications and packages use one finite `requires` block to declare which
protected operation families their code may attempt:

```text
requires {
    filesystem.read;
    filesystem.write;
    filesystem.metadata;
    environment.read;
    network.connect;
}
```

A requirement can name the exact resource. The program then asks for all the
named ones in one question when it starts, before its own code runs:

```text
requires {
    environment.read: "PORT";
    environment.read: "HOST";
    network.listen: "127.0.0.1:8080";
    filesystem.read: "config/app.json";
    network.connect;
}
```

`y` approves exactly that list, and resources that were already approved are not
in it. `n` denies the list until the program ends, without asking again. A
requirement without a resource, such as `network.connect` here, is asked for
when the program uses it, and so is any resource that is not named.

Each resource has the same form as in the question: a variable name, an address
with its port, an origin such as `https://example.com:443`. There are no
patterns. A file path can be relative to the project; in a compiled program that
you start directly, it is relative to the current directory. A capability is
written either with resources or without one. `process.execute` and
`process.shell` cannot name theirs. A package can name its own resources: the
question shows which package asks, and the approval is only for it.

Requirements propagate through the locked dependency graph. Zirk retains each
requester's package identity, version/integrity, and full dependency path, even
when multiple requesters use the same effective scope. A package requests a
capability; it cannot authorize itself or the application. The application
does not need to copy transitive requirements by hand.

A declaration is not consent. At the protected operation, Zirk checks the
concrete resource, such as an exact file path, environment variable name,
network origin, or listener address and port. Connecting does not grant
listening, and read does not grant write. Metadata inspection has its own
narrower capability; a read grant also permits metadata inspection at that
exact path, but metadata consent does not permit reading file contents. A
dynamically selected listener requests that exact endpoint; port `0` is
treated as an ephemeral-bind request for the selected address.

If a matching user-owned approval is missing and the CLI has a terminal, Zirk
shows the project, operation, capability, exact resource, and requesting
package/path, then asks `[y/N]`. Yes stores that exact scope and permits the
current operation. For a direct application request, the CLI ensures the
application `.zkinit` exists and adds a missing `requires` declaration. A
transitive dependency's requirement is not copied into the app manually. No
denies only that operation and writes no approval. Without a terminal, Zirk
fails closed without waiting for input.

A program that `zirk build` made and you start directly, without `zirk run`,
has no project to keep an answer for. It asks too, but `y` counts only until
that program ends: nothing is saved, the next start asks again, and what you
approved for `zirk run` does not apply to it. Without a terminal it is denied.

A `.zrk` file outside a project has its own approvals: they apply to that file,
also after you edit it, and to no other script in its directory or below. The
`.zkinit` that the first approval writes there does not change this. Name the
file to manage its approvals, as in `zirk permissions revoke script.zrk`. Once
you edit that `.zkinit` beyond its `requires` block, the directory is a project
whose files share one approval.

Missing consent does not stop application startup. A preserved `Result` can be
handled with `match`; in an ordinary value context, the language's existing
error projection produces `null`. Zirk prints a deduplicated warning that the
operation was attempted and denied, with its resource and requester, without
printing secret values. Other program execution continues unless the program
chooses to stop.

The current native runtime enforces environment/secret, network, and delivered
filesystem operations, including exact path reads/writes, HTTP destinations,
proxy origins, DNS answers, redirects, TCP/UDP listeners, UDP destinations,
local endpoints, and interface inspection. Process capability identifiers
remain reserved until compiler-owned process APIs are delivered.

---

**Previous:** [← Globals](06-globals.md) · **Next:** [Permission phases](08-compile-permissions.md)
