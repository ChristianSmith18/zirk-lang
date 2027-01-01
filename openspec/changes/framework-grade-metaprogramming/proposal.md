## Why

Zirk's bounded decorator pipeline can describe and generate a small set of checked declarations, but it does not yet provide the typed metadata, project-wide aggregation, static dependency construction, request binding, or generator integration needed to build mature framework ecosystems. This change defines a framework-enabling compiler and runtime contract while preserving target-local metadata, pure deterministic decorator expansion, and ordinary type/effect checking.

## What Changes

- Extend decorators with a closed typed emission API that lets each supported target emit descriptors and references to that target, without exposing sibling declarations, project state, or arbitrary AST/source construction.
- Add deterministic project/package aggregation for emitted descriptors, with collision diagnostics, explicit ordering, generated-code provenance, and normal compiler validation.
- Define statically generated dependency-injection graphs, typed factories, provider scopes, lifecycle and cleanup behavior, and compile-time diagnostics for missing, ambiguous, cyclic, or scope-invalid dependencies.
- Define typed HTTP route and parameter-binding descriptors that connect decorated handlers to the existing `std.http` router, validation, response conversion, and generated API documentation.
- Define a reproducible build-generator contract for framework assets such as component templates and persistence mappings. Generator inputs and outputs are explicit build artifacts; decorator evaluation remains pure and has no filesystem, network, environment, process, clock, or randomness access.
- Carry generated framework metadata, factory contracts, and provenance through package APIs and locked package consumption without runtime decorator scanning or implicit metadata retention.
- Add runnable vertical examples for a FastAPI-like HTTP service, a NestJS-like modular provider graph, an Angular-like typed component/template build, and a Spring-like service/entity transaction boundary. These demonstrate framework-enabling capabilities, not source/API compatibility or complete clones of those products.
- Reconcile the overlapping decorator completion changes before implementation and assign each remaining requirement one canonical owner. Preserve the existing three-wrapper ceiling and fail with a compile-time diagnostic on overflow.

## Capabilities

### New Capabilities

- `zirk-framework-metadata`: Typed target-local descriptor emission, stable references to decorated declarations, deterministic graph aggregation, collision handling, and provenance.
- `zirk-framework-di`: Statically checked provider graphs, generated typed factories, scopes, lifecycle, cancellation, and cleanup semantics.
- `zirk-framework-http-binding`: Route registration and typed path/query/header/body/dependency binding through the existing HTTP server and router.
- `zirk-framework-generators`: Reproducible framework build generators for declared non-Zirk inputs such as templates and persistence schemas; generated code re-enters normal Zirk checking.

### Modified Capabilities

- `zirk-decorators`: Broaden the typed emission surface while keeping target-local visibility, pure bounded expansion, the three-wrapper ceiling, and compile-time erasure. Remove conflicting compile-time host-effect/consent semantics.
- `zirk-packages`: Export and verify generated framework registries, factory/API contracts, build inputs, and provenance in locked package graphs.
- `zirk-http`: Integrate generated typed route tables and parameter bindings with existing routing, middleware, response, and server-scope contracts.
- `zirk-project-model`: Track explicit generator inputs, outputs, cache keys, invalidation, and reproducible build results.

## Impact

The change affects decorator expansion, compiler metadata and IR, module-graph processing, project builds and caches, package API/provenance, HTTP routing, diagnostics, CLI/build tooling, generated-source maps, and native/interpreter/browser conformance where supported. It adds framework-oriented compile-time contracts and runtime library behavior but does not add framework-specific language targets such as `module`, `controller`, `component`, or `entity`. It does not add runtime reflection or give decorators host permissions. Public semantics, examples, status, limitations, and roadmap changes require a companion `../zirk-lang-site` sync from the reviewed compiler revision.

## Withdrawn

On 2027-01-01 the build generators (`generators` in `.zkinit`, `zirk generate`) and the component templates that depended on them were removed. A tool that writes source files is a program of its own, not part of the language. The specs `zirk-framework-generators` and `zirk-project-model` of this change were deleted; section 5 of the tasks and the component demonstration describe removed work.

The persistence mapping (schema `persistence`, its generated row classes and adapters) was removed the same day for the same reason: a framework or a library maps its own entities.
