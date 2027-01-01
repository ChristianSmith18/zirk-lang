## Decisions

**Syntax.** One resource for each line, and a capability may repeat:

```text
requires {
    environment.read: "PORT";
    environment.read: "HOST";
    secrets.read: "DATABASE_URL";
    network.listen: "127.0.0.1:8080";
    filesystem.read: "config/app.json";
    network.connect;
}
```

A path is relative to the project or, in a compiled program started directly, to the current directory. The resource has the same form as in the question of today and is validated when the manifest is read. There are no patterns: an approval is always for an exact resource. A capability written with and without a resource is an error, because the second one already covers the first.

**It does not grant anything.** The declaration only moves the question to the start. The approvals are the records of today, one for each resource and requester, so `inspect`, `diff`, `history` and `revoke` do not change.

**One question.** It groups the resources by requester, and shows first the ones of the application. A package may name its own; the question says which package asks, and the approval is only for it. `y` approves the list and nothing else. `n` denies the list for this run, without asking again at each use, and the program starts. Resources that were approved are not listed, and with none missing there is no question.

**Before the program runs.** The question appears before any code of the program, so nothing that the program prints can take its place. Text typed before it does not answer it.

**Without a terminal** nothing is asked and nothing is approved, as today.

**Compiled programs.** The list travels in the program. The question appears when it starts and the answer lasts until it ends.

**Not accepted:** `process.shell`, which has no exact resource and is never saved, and `process.execute`, whose resource has the arguments, the directory and the content of the program, which nobody writes by hand.

## Security

- A long list could hide a resource. Each one goes in its own line, escaped as today, and the question ends with the count of resources.
- Editing `requires` changes the digest of the manifest. Approvals that exist follow the rules of today.
