## Today

An approval has a requester, a capability and an exact resource. The application and each package are different requesters. With `network.listen: "127.0.0.1:3000"` in the manifest of an application that uses `zirkles`, the start asks for the application, which does not open the listener, and then the listener asks for `zirkles`.

## Proposal

```text
Zirk permission request
  Project: guards
  Requested by: guards
    network.listen: 127.0.0.1:3000
      also for the package zirkles
    environment.read: PORT
      also for the package zirkles
    secrets.read: DATABASE_URL
Allow these 3 exact operations? [y/N]
```

- **Which packages.** The direct dependencies of the application that declare the capability in their own `requires`. A package of a package is not included: it asks under its own name, as today.
- **Which resources.** Only the ones that the manifest of the application names. There are no patterns.
- **What is saved.** One record for the application and one for each package shown, the same as if the person had approved each question. Any of them can be revoked alone, with `zirk permissions revoke <project> --only <name>`.
- **What is not shared.** `secrets.read`: its value is a secret by declaration. `native.call` is not shared either, because native code could read a secret. A package that needs one of them asks for it under its own name.
- **`n`** denies the list for this run, to the application and to the packages shown.
- **Later changes.** When an update makes a package declare another capability, or the application adds a dependency, the start asks again, only for what is missing.
- **Without a terminal** nothing is approved, as today.

## Security

- A package receives access that it has not asked for yet. The declaration in its `requires` says that it may, and the question names it, but the person no longer sees the moment of its first use.
- A package that declares `environment.read` for one variable receives every variable that the application names with `environment.read`. What is private belongs in `secrets.read`, and the handbook has to say so.
- The name of a package comes from the locked graph, not from the package when it runs, and is escaped as today.

## Alternatives

- **The application says who uses it**, as in `network.listen: "127.0.0.1:3000" for zirkles;`. It is the most exact one and shares nothing by itself, but every application of a framework has to write it.
- **Keep the questions apart.** Nothing changes: one question of the application and one for each resource that a package uses.

The proposal was chosen. The first alternative can be added later for who wants to limit a package.
