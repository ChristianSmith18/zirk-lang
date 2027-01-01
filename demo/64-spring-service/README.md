# Spring-like transactional service

This vertical example has a repository method wrapped by the native `Around`
decorator mechanism, and a resource-managed transaction. It shows transaction
boundaries; it does not include SQL, a database driver, or an ORM.

Run the service:

```sh
zirk run .
```

The expected output is:

```text
begin
commit
saved:42
transaction-closed
begin
rollback
failed:write failed
transaction-closed
```

The wrapper commits a successful save, rolls back a
declared failure, and the surrounding resource scope closes each transaction
on both paths.

The end-to-end demo test checks
the transactional output and cleanup.
