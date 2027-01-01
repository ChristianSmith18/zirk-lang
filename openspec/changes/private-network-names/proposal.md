## Why

A host name is refused when it leads to a private address, so that a permitted name cannot be used to reach an internal service. A server in a cloud or in containers finds its own database that way: `db` is `10.0.0.5`. Christian approved allowing it when the question says so clearly, with the default unchanged.

## What Changes

- A manifest can name an origin for a private network: `network.connect: "private tcp://db:5432"`.
- The question says that the name may lead to a private network or to this computer.
- Without `private` nothing changes, except that the refusal says what to write.
- The addresses where a cloud gives its credentials stay closed in every case.

## Impact

`zirk-runtime-core` (the policy and the form), `zirk-runtime` (the checks), `zirk-cli` (the manifest), and the handbook.
