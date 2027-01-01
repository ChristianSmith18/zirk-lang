# Permission approval and audit

`requires` declares possible operations. User consent is stored separately in
the current user's Zirk security directory, outside the repository. A signed
record binds exact approved resource scopes to the canonical project identity
and the locked dependency/requester graph. Editing a manifest or installing a
package cannot create consent. Moving a project, changing its identity, or
changing the locked requester graph makes the previous record stale.

## Inspecting consent

```text
zirk permissions inspect .
zirk permissions diff .
zirk permissions history .
zirk permissions revoke .
```

`inspect` shows direct and transitive requirements, requesters, dependency
paths, and currently saved exact resources. `diff` compares the requirement
tree with signed consent. `history` verifies signed approval/revocation events
and shows requester, resource, actor, and timestamp. `revoke` removes the
project's approval record; a later operation must request or receive consent
again. With `--only <name>` it removes only the approvals of one package, or the
ones of the application when it is the name of the project. `zirk permissions approve` no longer creates a project-wide grant; it
reports that consent is requested for the exact resource when code reaches the
operation. It approves a [compiled program](#a-compiled-program).

`inspect` also lists the `extern` functions declared by the application and by
each package. `diff` reports the native functions added or removed since the
last signed approval; with no approval yet, every one is reported as added.

Invisible, control, and separator characters in any value these commands or the
prompt display appear as visible escapes such as `\n` or `\u{202e}`, and a
backslash appears as `\\`.

## First use

When `requires` names exact resources, the ones without an approval are asked
for together when the program starts. See
[capability requirements](07-runtime-permissions.md).

At an unapproved protected operation, an interactive terminal displays the
project, operation, capability, concrete resource, requesting package, and
dependency path, then asks for `y` or `n`. `y` persists only that exact scope
and permits the current operation. `n` stores no consent and denies that
operation. Text typed before the question appears does not answer it. A
non-interactive run, or one whose standard error is redirected so that the
question would not be visible, denies the operation immediately and does not
hang or infer approval. For a compiled program started directly, `y` lasts until
the program ends and is neither saved nor recorded in the history; the next
section says how to approve it once.

Consent belongs to the requester named in the prompt. Approving an environment
variable for your application does not let a dependency read it, and approving
it for one dependency does not authorize another one or your application.
Closures and callbacks act for the package that wrote them, wherever they are
called. Approval records created before requesters were stored grant nothing,
so Zirk asks once more.

## A compiled program

A program that you start directly, without `zirk run`, has its own approval:

```text
zirk build
zirk permissions approve build/shop
```

`approve` reads from the file what the manifests name, without running the
program, and asks once. It needs a terminal. The approval is for that path and
that exact file, and relative paths start at the directory where you approved.
A copy, or a file with one byte changed, is not approved, and to approve it is to
answer the whole question again.

After `zirk build` writes the program again:

| What changed | What is asked |
| --- | --- |
| Nothing in the code | nothing: `zirk build` notes the new file |
| A manifest names another resource | what the changed part names |
| The code of a package | what is for that package |
| The code or the manifest of the application | what is for the application, and what it shares with its packages |

The question also lists what stays approved for the new file. `zirk permissions
inspect`, `history` and `revoke` take the program too, and `revoke` also one
that was deleted. A resource that the manifests stop naming is not allowed any
more. A
capability without a resource cannot be approved before it is used.

### On a server

Nobody answers questions on a server, so the approval travels as a file:

```text
zirk build --release --target x86_64-linux
zirk permissions approve build/x86_64-linux/shop
zirk permissions export build/x86_64-linux/shop > permissions
```

```dockerfile
FROM alpine
COPY permissions /etc/zirk/permissions
COPY build/x86_64-linux/shop /shop
USER nobody
CMD ["/shop"]
```

The program reads `/etc/zirk/permissions` when it starts without a saved
approval. The file counts only if it, `/etc/zirk` and the directories above
belong to root, are not links, and nobody else can write them. Otherwise it is
ignored, everything is denied, and the log says why. It is for one program, and
it has the hash of the application and of each package: a part with other code
loses its permissions, and the log names it. Relative paths start at the
directory where the program starts, and a link in a path counts only if it
belongs to root. A `ConfigMap` or a `Secret` that Kubernetes mounts as a
directory is made of links, so its file is ignored: put the file in the image,
or mount it alone with `subPath`.

Build, approve and export together for each version: the code of the application
is part of what was approved.

### Yes to everything

`zirk run . --allow-all`, or `ZIRK_ALLOW_ALL=1` for a compiled program, allows
all that the program and its packages ask for. It lasts for that process, saves
nothing, and writes one line that says so. `zirk run` does not read the
variable. The variable is gone before any code
of the program runs, so a process that the program starts does not inherit it.
The directory of the approvals, `/etc/zirk`, the addresses where a cloud
machine gives its credentials (such as `169.254.169.254`), and private addresses behind a name
stay closed.

### What it protects from

The hashes show a change that nobody reviewed, in your code or in a package.
They do not protect from who can replace the program or the file of the server:
another program does not have to ask at all. Run the program as a user that is
not root, and decide who can change the image and its variables.

## Where it is kept

The approval record is user-owned, private to the operating-system user, and
authenticated with a local signing key. Scope changes and requester graph
changes invalidate the affected approval. The signed history is append-only
for audit purposes; failure to write a history event does not undo a grant
that was already durably saved.

Zirk uses that storage only while it is private: on Unix by its owner and mode,
and on Windows by its owner and access list, which may name only you, SYSTEM and
Administrators. On Windows, a key or record that fails the check is reported and
never repaired: remove it and approve again.

---

**Previous:** [← Reproducible builds](13-reproducible-builds.md) · **Next:** [Standard library](../04-standard-library/README.md)
