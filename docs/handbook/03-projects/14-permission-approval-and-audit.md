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
operation.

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
the program ends and is neither saved nor recorded in the history.

Consent belongs to the requester named in the prompt. Approving an environment
variable for your application does not let a dependency read it, and approving
it for one dependency does not authorize another one or your application.
Closures and callbacks act for the package that wrote them, wherever they are
called. Approval records created before requesters were stored grant nothing,
so Zirk asks once more.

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
