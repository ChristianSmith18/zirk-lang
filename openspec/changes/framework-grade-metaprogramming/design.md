## Context

See `proposal.md` for motivation and scope. The current decorator contract has five target kinds, compile-time erasure, typed target snapshots, and checked generation, but the implemented builder is narrow. Runtime reflection is explicitly excluded. The project already has a module/package graph, typed HTTP services, JSON codecs, resource ownership, an LLVM backend, an interpreter, and package API/provenance machinery; this change composes with those contracts instead of adding framework-specific compiler branches.

The accepted constraints are: decorators are pure and bounded; they see only their decorated target and explicit arguments; at most three runtime wrappers may apply to one element; generated declarations re-enter normal compiler checks; and no feature may silently widen permissions or visibility.

## Goals / Non-Goals

**Goals:**

- Give library authors a typed declarative way to emit metadata and static references for framework use.
- Aggregate those emissions deterministically over the reachable module/package graph without making graph contents visible to decorators.
- Resolve provider graphs and HTTP route bindings before startup and generate ordinary typed calls instead of reflective lookup.
- Support framework build generators for declared template/schema inputs while keeping generator transformations pure and outputs reproducible.
- Preserve package identity, source provenance, incremental invalidation, bounded resource use, and appropriate backend/tooling parity.

**Non-Goals:**

- Reproduce the APIs, runtimes, CLI, ecosystem, or compatibility guarantees of NestJS, Angular, Spring, or FastAPI.
- Add module, controller, component, entity, constructor, property, or accessor as decorator target kinds. Existing class/member/parameter targets express framework roles.
- Add arbitrary AST/source injection, general-purpose runtime reflection, decorator host effects, or automatic project scanning at runtime.
- Implement a database engine, browser DOM, CSS engine, or a complete HTML/template language.

## Decisions

### Use a typed descriptor IR with opaque checked target references

Each target receives its existing immutable typed view. New emission operations accept closed descriptor records and may bind an opaque compiler reference to that exact target. The reference is a compile-time identity, not a callable value available for inspection or invocation by decorator code. The compiler validates visibility, generic contract, effects, and schema before accepting it.

Alternatives considered: arbitrary syntax-tree builders would allow broader code generation but weaken the restricted model and raise hygiene, safety, and cache complexity; string names plus runtime lookup would reintroduce reflection and defer errors to startup. The descriptor IR keeps data inspectable and executable references static.

### Aggregate only after every target expansion completes

The compiler first expands each reachable decorated target independently. A later linker phase collects emitted records by schema and registry key. Ordering is defined by canonical package/module identity, source declaration position, then emission order within the target; hash-map iteration never affects output. Duplicate or incompatible keys fail before artifact publication. No target receives another target's record or the aggregate.

Alternative considered: class decorators could scan their class or project declarations. That violates the target-local rule and makes results depend on hidden discovery, so aggregation belongs to the compiler graph phase.

### Resolve DI statically and emit direct factories

Provider tokens, implementation references, constructor dependencies, qualifiers, and scope declarations become a typed graph. The compiler reports missing, ambiguous, inaccessible, cyclic, generic-incompatible, and lifetime-invalid edges before startup. Each application owns an explicit container; no instance is process-global. Application providers are cached within that container, request providers within the request context, and transient providers are constructed per generated resolution. Captive dependencies are rejected: application providers may only retain application dependencies; request providers may retain application or request dependencies; transient providers may retain application or transient dependencies. These conservative rules keep the static plan valid without runtime caller-scope inference. Request scopes attach to the existing HTTP request task; application resources close in reverse construction order. Cycles require an explicit future design and are rejected in this delivery.

Alternative considered: a runtime container that maps strings to constructors is simpler initially, but it requires reflection, weakens type errors, and adds per-resolution dispatch. Direct factories make failures static and preserve Zirk's visibility and effects.

### Integrate route descriptors with `std.http`

Method and parameter descriptors produce a typed route table with direct handler references. The router binds path/query/header/cookie/body values, applies declared validators, and resolves request-scoped providers before invocation. Route and parameter errors map through explicit typed policies; internal details remain hidden by default. API documentation is generated from the same checked descriptors and codec contracts.

The initial native binding primitive is all-or-error and lives in `zirk-runtime-core`: it preserves scalar values and declared argument order, rejects duplicate single-value inputs, applies documented query/cookie/value/body limits, and validates JSON media type and syntax before exposing a bound argument vector. Generated handlers are called only from the success branch. The v1 primitive supports checked scalar conversions and JSON values; aggregate request types require a generated codec adapter and fail closed until that adapter is present.

Generated route entries use the existing managed `HTTPRouteHandler` callback shape and are installed by one explicit `HTTPRouter.register_route_table` call before listening. The router validates the full batch against both existing handwritten routes and earlier entries in the batch before mutation, normalizes specificity itself, and then dispatches through its existing middleware and handler path. The listener, permissions, cancellation, request body ownership, and cleanup remain owned by the unchanged `HTTPServer` boundary.

The framework route pipeline is fixed as route match, request-scope open, dependency resolution, guards, binding, validation, interceptor entry, handler, interceptor unwind, declared error mapping, response serialization, and request-scope close. Interceptor entry follows declaration order and unwind reverses it. Error mappings key on compiler-assigned error type identities and contain only a bounded public status/message; unknown identities always map to `500 Internal Server Error` without copying internal details.

OpenAPI output is an explicit `zirk openapi` operation over checked compiler metadata. The current deterministic 3.1 subset covers built-in scalar schemas, nullable scalars, and arrays over supported item schemas, plus route parameters, validators, JSON bodies, and response media. User-defined object schemas require a checked generated codec schema; the command reports the route source range instead of emitting an invented object shape.

Alternative considered: a new HTTP stack would duplicate existing protocol, permission, streaming, and cancellation work. The generated route table should adapt to existing `std.http` contracts.

The v1 parameter validator vocabulary is closed and data-only: `required`, `non_empty`, integer `min`/`max`, and `min_length`/`max_length`. The compiler parses these into typed validator variants, checks value-type compatibility and contradictory bounds, and rejects unknown forms. Validators do not run user code and cannot contain regular expressions or callbacks; this keeps request validation deterministic and bounded.

### Treat templates and persistence schemas as explicit pure generators

Projects declare generator identity/version, configuration, input paths, output root, and budgets. Each locked package exposes a public `generate_<id>` function taking an ordered `List<Array<Byte>>` and canonical typed-config JSON, and returning versioned JSON with relative UTF-8 output files. The CLI invokes this function from verified package IR through the isolated compile-time executor, after preflight has rejected host effects in every reachable function. The host reads only canonical declared input paths and supplies immutable snapshots; no filesystem, process, environment, clock, random, network, output, or FFI capability is available to the transformation. The CLI exposes explicit generation and non-mutating check operations; normal `build`, `check`, and `run` never invoke an undeclared or unlocked generator implicitly. Outputs are staged, rechecked as ordinary Zirk, and published transactionally under the generated source root. File acquisition remains subject to existing project-root and permission rules; decorators never read files.

The component demonstration uses a deliberately small documented template/binding subset. Persistence generation emits typed mapping/codec artifacts and an adapter contract; database drivers and complete ORM behavior remain ordinary framework package work. This demonstrates extension points without putting HTML or database semantics into decorator execution.

The component template v1 subset is `{{ member }}` for a public `String` attribute and `on:event="method"` for a public zero-argument `Void` method. Each binding must match one declared component descriptor entry. Rendering emits ordinary Zirk that HTML-escapes interpolated values; event attributes are removed from serialized markup and represented by direct-call adapters that preserve declared effects. Arbitrary expressions, loops, conditional syntax, non-String interpolation, parameterized handlers, and undeclared or private members fail with template byte ranges. The generator returns explicit template-to-generated-line mappings. This is a compile-time view artifact, not a DOM runtime or browser event system.

Persistence mapping v1 is a compile-time contract and typed adapter, not an ORM or database driver. A mapping identifies a public entity class and table, then maps public scalar fields through a closed exact codec set (`String`, `Boolean`, same-width signed/unsigned integers, and `Float32`/`Float64`). It rejects nullable and aggregate fields until a codec contract handles them. Keys reference mapped fields. Data-only `not_null`, `unique`, and `index` constraints reference one or more mapped fields and are checked for duplicate names and invalid combinations. A relation names a declared entity and mapped key; the compiler resolves it against reachable source/package metadata and records the opaque target reference. The generated package surface contains a typed row class and direct entity-to-row adapter; the database package remains responsible for SQL, transactions, and I/O.

Alternative considered: allowing decorators to read template/schema files would add ambient build effects and make cache invalidation less reliable. Running arbitrary build scripts during every compile would make builds less predictable and harder to secure.

### Version generated metadata and package payloads

Descriptor schemas, generator outputs, API identities, and provenance have explicit versions and fingerprints. Package verification validates every reference before exposing generated declarations. Existing package artifact readers remain compatible; framework metadata is carried in a versioned artifact section or format revision rather than silently changing the meaning of existing bytes. Unknown required schema versions fail closed; optional metadata may be ignored only when the consumer does not request that capability.

Alternative considered: serializing only human-readable names is compact but cannot preserve type/effect identity or diagnose stale references safely.

### Keep wrapper order and expansion budgets explicit

Existing decorator source order remains authoritative. Runtime wrappers are counted after repeatable expansion and cross-decorator composition; a fourth layer fails before commit. Framework request middleware is represented as a separate ordered registry and does not bypass the per-element wrapper ceiling. Expansion rounds, generator work, graph nodes, descriptors, and output sizes use documented deterministic limits.

## Risks / Trade-offs

- [This change crosses compiler, project, package, HTTP, and runtime surfaces] → Reconcile the nine active decorator changes first; map each checklist item to one owner and do not duplicate their remaining delivery work.
- [Descriptor schemas can become an unstable public ABI] → Version schemas, include them in package fingerprints, reject unknown required versions, and add compatibility fixtures.
- [Static graphs can make plugin/provider cases less dynamic] → Provide explicit factory and qualifier descriptors; keep unresolved dynamic lookup out of this change and report it as a limit.
- [Generator inputs can leak data or make builds non-reproducible] → Restrict inputs to declared roots, pass immutable snapshots, exclude ambient state, bound work, and publish outputs transactionally.
- [Framework examples can overstate equivalence] → Label each as a vertical capability slice, test the real generated path, and state which runtime/framework features remain package-level work.
- [Cross-backend support may differ] → Declare target availability per capability and require native/interpreter/browser evidence for each supported path before status changes.
- [Performance optimizations can obscure semantics] → Require direct-call/static-table measurements and prove wrapper, route, and DI behavior before accepting optimization claims.

## Migration Plan

1. Reconcile and classify all active decorator changes and worktrees; confirm the accepted pure/target-local/three-wrapper contract and record an evidence baseline.
2. Implement and validate the descriptor IR, target references, graph aggregation, generator manifest and package serialization before framework-specific execution paths.
3. Implement DI factories and route binding using existing class, resource, HTTP, JSON, and task-scope contracts.
4. Implement the bounded component-template and persistence-mapping generator slices; re-run normal compiler checking on every generated source set.
5. Add and execute the four vertical examples and negative cases across the applicable compiler engines and package paths.
6. Update normative specs, handbook, feature status, limitations, roadmap, examples, and the companion website from verified evidence. If any required row lacks evidence, retain `partial` status and name the blocker.

Rollback consists of disabling the new descriptor/generator schema versions and rejecting their artifacts; existing hand-written Zirk APIs and package imports remain usable. No migration rewrites user source files.
