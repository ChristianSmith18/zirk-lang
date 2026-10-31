## Why

The decorator implementation is usable for its delivered subset, but documented `Around` wrappers still reject generic and variadic callables, repeatable wrapper applications cannot bind their individual arguments into runtime layers, and package inspection does not produce a portable artifact that carries decorator provenance. Closing these gaps makes the documented callable contract testable across compilation and package consumption instead of leaving important behavior as source-only metadata.

## What Changes

- Support `Around(next)` for generic and variadic functions and concrete methods while preserving type parameters, constraints, defaults, labels, variadic forwarding, errors, effects, and receiver behavior.
- Expand a repeatable `Wrap` group into one validated runtime wrapper layer per source application. Substitute each application's typed compile-time arguments hygienically, preserve declared composition order, and reject unsupported values or effects before committing generated code.
- Define a versioned, deterministic, source-free `.zpkg` container and implement package creation, integrity verification, and local artifact consumption. Include portable executable IR (including client-specializable generic templates), manifest identity, a complete typed import API, documentation, source-map metadata, and complete generated-to-application decorator provenance chains. Do not include original source files or source snippets.
- Verify package integrity and schema compatibility before parsing or loading package content; reject path traversal, duplicate paths, oversized entries, malformed metadata, source entries, and tampered content with package-relative diagnostics. Load artifact consumers from API and IR without extracting sources or rerunning decorators.
- Add focused compiler/package tests, runnable demos, performance measurements for wrapper call overhead and package build/verification, and update the normative documentation, feature status, limitations, and companion website content.
- Keep registry acquisition, remote publication, signing, and automatic runtime decorator reflection outside this change.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: require generic/variadic `Around` support, per-application repeatable runtime wrapper materialization, complete provenance records, and bounded overhead validated by measurements.
- `zirk-packages`: require deterministic `.zpkg` creation and loading, complete typed API/provenance metadata, and integrity verification before package content is consumed.

## Impact

- Compiler crates: `zirk-decorators`, `zirk-sema`, `zirk-interpreter`, `zirk-ir`, and `zirk-cli`; package resolution, portable IR loading, API metadata, and diagnostic source maps.
- Package artifact format and local path dependency behavior, including source-free API import, portable IR linking, and generic specialization from artifact templates. No registry client, remote upload, or signing service is added.
- Decorator fixtures and demos, package fixtures, handbook and normative semantics, feature status, roadmap/limitations, and `../zirk-lang-site`. Website synchronization must follow the repository's committed-docs and clean-site workflow, with a reviewed audit date for project-status changes.
