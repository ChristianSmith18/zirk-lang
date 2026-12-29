## Why

Zirk decorators already cover observation, wrapping, static dependency injection, and simple routes, but a library author cannot yet build a NestJS-class framework with them. Checks run on 29 December 2026 found three kinds of gap:

- **Accepted code that does nothing.** A `@Route` on a method compiles and appears in `zirk openapi`, then answers 404. A route with a class as JSON body compiles without a warning and answers 404. Both cases are required by the `zirk-framework-http-binding` requirements of `framework-grade-metaprogramming`, whose tasks are all ticked.
- **Reuse stops at the file or project.** A decorator cannot be imported from a package, one `Around` cannot serve two signatures, and a class decorator cannot see the decorators of its own members.
- **Uneven wrapper cost.** The common forwarding wrapper costs nothing, but a wrapper that stores the result, branches, or repeats `next` allocates one object per call and per layer.

This change is one plan for closing those gaps. It merges the six improvements of the December 2026 decorator review with the useful parts of a second, external investigation.

## What Changes

**Specified now; no language decision needed**
- When a program uses the generated route table, every route it declares is served or rejected at compile time. The server and `zirk openapi` read the same resolved route.
- A call to a generated method compiles, or gets an ordinary diagnostic. Today it can crash the compiler even when the call is correct.
- A wrapper allocates only when `next` escapes its body.
- Routes work on methods, with class JSON bodies, and with query, header, and cookie parameters, as already required.
- `zirk expand` shows what the decorators of a file generated.
- `share fn dec` can be imported from a source package and from a `.zpkg` artifact. The artifact format gains a versioned section.

**Approved by the owner on 29 December 2026**
- D1: `next(...)` forwards all arguments whatever the signature.
- D2: a class decorator reads the decorators of its own members.

**Designed only; each needs the owner's approval before it gets requirements**
- D3: custom validators, and the moment at which they run.
- D4: generated methods use the fields of their class.
- D5: libraries define their own typed metadata.

Nothing specified here breaks a program that works today. Programs whose routes were silently dropped will stop compiling until the route is fixed.

Public impact: this affects public documentation, syntax examples, implementation status, and limitations, and D1 to D5 would change normative semantics. `../zirk-lang-site` is an impacted companion repository: after each delivered stage is committed and merged, its content is synchronized and its status copy reviewed. The published status of routes on methods and class bodies needs correction even if nothing else here is approved.

## Capabilities

### New Capabilities
- `zirk-framework-http-binding`: every accepted route is served or rejected, from one resolved description. The capability is introduced by `framework-grade-metaprogramming`, which is not archived yet; this change only adds requirements to it.

### Modified Capabilities
- `zirk-decorators`: cost of wrappers, and diagnostics for calls to generated methods.
- `zirk-cli-commands`: the `expand` command.
- `zirk-packages`: packages export decorators.

## Impact

- Crates: `zirk-decorators`, `zirk-cli` (route generation, OpenAPI, packages, `expand`), `zirk-ir` (the crash), and `zirk-sema` (visibility of imported decorators). D1 also touches `zirk-parser`, `zirk-format`, `zirk-ide`, and the editor grammars.
- `.zpkg` gains an optional section. Artifacts without decorators keep their current form.
- Based on the local branch `feat/harden-optimize-complete`. Implementation starts after the open work there on code generation settles, because both touch the same crates.
- Companion repository: `../zirk-lang-site`.
