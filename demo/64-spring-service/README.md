# Spring-like service and persistence slice

This vertical example combines a typed `@Entity` mapping with the compiler's
generated row class and entity adapter, a repository method wrapped by the
native `Around` decorator mechanism, and a resource-managed transaction.
It demonstrates compile-time mapping and transaction boundaries; it does not
include SQL, a database driver, or an ORM runtime.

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

The entity metadata maps `User.id` and `User.name` to the `users` row using
the `int32` and `string` codecs. The generated typed adapter is checked with
the rest of the program. The wrapper commits a successful save, rolls back a
declared failure, and the surrounding resource scope closes each transaction
on both paths.

`cargo test -p zirk-cli --test framework_metadata_graph
spring_like_demo_generates_a_typed_persistence_adapter -- --exact --nocapture`
checks the generated row and adapter source. The end-to-end demo test checks
the transactional output and cleanup.
