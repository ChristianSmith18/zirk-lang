## Why

The decorator pipeline is broadly implemented, but its published support matrix still records concrete capability gaps that prevent an honest 100% readiness claim: general typed builder and validator coverage, aggregate compile-time values for repeated wrappers, browser consumption of verified package artifacts, and hosted HTTPS registry lifecycle support. Closing these gaps will make the documented restricted model usable across the compiler's supported delivery paths without adding arbitrary syntax injection or ambient compile-time effects.

## What Changes

- Complete the finite, typed decorator builder and validation catalogs for the five existing targets, with transactional staging, ordinary semantic revalidation, stable diagnostics, and explicit rejection of unsupported shapes.
- Extend repeatable runtime wrapper materialization to bounded, detached immutable aggregate arguments and deterministic pure compile-time expressions; continue to reject runtime captures, handles, host effects, and values that cannot be serialized safely.
- Complete performance evidence for wrapper execution, including measured runtime allocations and sustained variadic workloads, and fix any correctness or resource failure found by that workload before claiming it supported.
- Add browser compilation support for caller-supplied, integrity-verified `.zpkg` artifacts through bounded in-memory package inputs, without filesystem or implicit network access.
- Implement and verify hosted HTTPS registry interoperability for signed `.zpkg` publication and resolution, including trust configuration, immutable versions, retry behavior, and package yanking semantics.
- Update the support matrix, normative semantics, package/browser documentation, runnable demos, feature status, limitations, roadmap, and the companion website from tested evidence.
- Keep a `partial` feature status wherever any documented capability or delivery target remains unsupported or lacks linked passing evidence.

## Capabilities

### New Capabilities

### Modified Capabilities

- `zirk-decorators`: expand the supported finite builder/validator surface and repeatable argument materialization while preserving the compile-time-only, pure, bounded, typed model.
- `zirk-packages`: define hosted HTTPS registry transport, signed artifact lifecycle, yanking, deterministic lock behavior, and verified package inputs for browser consumers.
- `zirk-browser-compiler`: support bounded in-memory imports from caller-supplied verified `.zpkg` artifacts while retaining a hermetic default and no ambient filesystem or network access.

## Impact

Affected areas include `zirk-decorators`, semantic checking, interpreter/IR lowering, CLI package and registry resolution, `.zpkg` API/provenance, the browser compiler and its TypeScript contract, tests, demos, and public documentation. This changes normative decorator, package, and browser-import behavior and therefore requires synchronization and validation in `../zirk-lang-site` after the compiler documentation is committed. Hosted-registry interoperability tests must use deterministic local HTTPS fixtures; no production registry credentials or external publication are required for acceptance.
