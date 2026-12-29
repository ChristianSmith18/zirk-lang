## Context

See proposal.md for motivation. Facts below were checked against the compiler at commit `53552c4f`; the decorator crate, the route generator, and the OpenAPI emitter are unchanged in the integration branch at `a913479b`.

### Current state

| Area | What the code does |
| --- | --- |
| Routes | `append_generated_dependency_routes` keeps only records with `target_kind == "function"`, then drops a route with `continue` when the return type, an error mapping, or a binding is unsupported. `framework_openapi.rs` reads the raw records with its own rules, so the two disagree. |
| Wrappers | Layers become nested lambdas. A chain is inlined only if every layer is `Around`, each forwards all arguments once inside one returned expression, and the target body is a single `return`. |
| Expansion | Pure, bounded, cached per application by a SHA-256 key over the decorator, its arguments, and target metadata. |
| Packages | `.zpkg` already carries checked declarations for exported generic functions and methods (`generic_templates`), with source files and spans. It carries framework records but no decorators. |
| Provenance | Every generated declaration records its decorator, application, target, phase, and round. |

### What wrappers cost today

Twenty million calls of a small arithmetic function, release build, macOS aarch64, five runs. The machine was shared with other work, so times are indicative (the slowest run was up to three times the median). Object counts are exact.

| Case | Objects allocated per call | Median ns per call |
| --- | ---: | ---: |
| No decorator | 0 | 5.6 |
| One forwarding `Around` | 0 | 5.5 |
| Three forwarding `Around` | 0 | 7.2 |
| Three `Before` | 0 | 5.7 |
| `Around` that stores the result in a variable | 1 | 19 |
| `Around` with one `if` before `next` | 1 | 25 |
| `Around` that may repeat `next` | 1 | 34 |
| Three `Around`, each with one `if` | 3 | 54 |
| `Before` plus a returning `Around` | 2 | 53 |
| Returning `Around` over a two-statement function | 1 | 35 |

With one or three forwarding wrappers, the disassembly of the whole executable is identical to the undecorated program. The proposed acceptance test for `@Identity` therefore already passes. The cost is in ordinary wrappers: timing, logging, caching, authorization, and retry all store, branch, or repeat.

### What the literature supports

- **Optimising AspectJ** (Avgustinov et al., PLDI 2005). Read in full for `around`. Closures are needed only for circular advice. In `sim-nullptr-rec`, `abc` takes 23.6 s and the closure-based `ajc` 124.0 s. In `ants-profiler`, aggressive inlining goes from 22.5 s to 19.2 s and from 7,202 to 13,333 instructions: about 15% less time and 85% more code. Inlining is not always a win: in `sim-nullptr` it is slower (23.9 s against 21.9 s). These are JVM 1.4 results and support the direction, not a figure for Zirk.
- **Multi-stage Programming with Generative and Analytical Macros** (Stucki et al., GPCE 2021). Proves progress and preservation for a calculus where macros are compiled separately. Local variables do not cross stages; global definitions do. Its calculus does not cover type polymorphism or existential pattern types.
- **Beyond Notations** (Ullrich and de Moura, LMCS 2022). Read: introduction, macro system, and the hygiene algorithm. Names introduced by an expansion get a fresh scope; names that refer to existing declarations keep that reference.
- **Swift macros** (SE-0389, SE-0415). A macro declares beforehand the names it makes visible. Swift allows at most one body macro per function; Zirk already composes several.
- **KSP** separates outputs that depend on one source from those that aggregate many. Only the second kind must be redone when any file changes.
- **ASP.NET request delegate generator** warns and falls back to run-time generation when it cannot resolve a handler. Zirk has no such fallback, so an unsupported route must be an error.

Not read: the body of the EPFL thesis (abstract only), evidence passing, *Build Systems à la Carte*, and virtualized continuations. No decision here rests on them.

## Goals / Non-Goals

**Goals:**
- Small stages, each testable and useful alone.
- No accepted decorator application without effect.
- Reuse what exists: provenance, per-application cache, and package templates.

**Non-Goals:**
- Quoting or arbitrary syntax generation inside decorators.
- Run-time reflection.
- Compatibility with NestJS or any other framework.

## Decisions

### Stages, order, and cost

Cost is relative: low is one or two files, medium is one subsystem, high crosses the compiler or changes a format.

| Stage | Content | Cost | Needs a decision |
| --- | --- | --- | --- |
| 1 | Errors instead of dropped routes; one resolved route; the crash | Low | No |
| 2 | Wrappers without allocation | Medium | No |
| 3 | Routes on methods, class bodies, query, header, cookie | Medium | No |
| 4 | `next(...)` | Low to medium | D1, approved |
| 5 | Import decorators: source packages, then `.zpkg` | Medium, then high | No |
| 6 | Read the decorators of own members | Medium | D2, approved |
| 7 | `zirk expand` | Medium | No |
| 8 | Custom validators | Medium | D3 |
| 9 | Generated methods that use fields | High | D4 |
| 10 | Library-defined metadata | High | D5 |

Stages 1 to 6 are what a controller framework distributed as a package needs. Wrapper cost moves ahead of the ergonomic work because the measurement shows ordinary wrappers allocate, and because `next(...)` will make such wrappers more common. Stages 2, 3, and 5 do not depend on each other.

### One resolved route

Resolve each record once into method, path, handler, receiver, parameters, dependencies, errors, and response, or into a diagnostic. Route generation and OpenAPI both consume the result. A type OpenAPI cannot describe but the server can handle stays an error of `zirk openapi` only, as already required.

Alternative: replace each `continue` with an error. Smaller, but the two rule sets would drift again.

The rule applies to programs that call the generated route table. A program that never asks for it has no server, and its routes are only metadata for tools such as `zirk openapi`; existing programs and tests rely on that. A program that asks for the table gets it even when none of its routes needs a provider. Today such a program receives an empty table.

### The crash on generated methods

The first description of this crash was wrong: it does not depend on a missing argument. In the provisional pass, before the generated method exists, a call to it is accepted without marking the enclosing function as incomplete. A read of a generated field does mark it. Unless something else marks the function, lowering then treats the call as a field read and panics. The fix belongs to the integration work that is already changing that code; this change only adds its own regression cases.

### Static layers instead of closures

Each application is already expanded per target, so each layer can be a private function that calls the next one directly. `next` becomes a call, and decorator arguments become parameters or constants. Only when `next` is stored, returned, passed, or captured by a lambda does the layer keep a callable value.

Alternatives:
- Widen the current syntactic inliner. Every new body shape would need its own case.
- One shared body with a dispatch number, as `abc` does. It saves code when a large decorator applies to many targets. It is worth revisiting only if measured executable size grows; LLVM can already inline small layers.

The limit of three wrappers stays. It is an agreed limit, and whether to raise it should be decided with the numbers from this stage.

### D1. `next(...)` over `next.forward()` (approved)

```zirk
fn dec Timed() {
    function(target) { match target.transform { Wrap(wrapper) => { match target.wrap {
        Around(next) => {
            inmut result = next(...);
            return result;
        }
        _ => {}
    } } _ => {} } }
}
```

Today the body must write `next(n)`, where `n` is a parameter name of the decorated function. The decorator therefore only fits functions with that parameter.

| | `next(...)` | `next.forward()` |
| --- | --- | --- |
| Reads as | A call with everything received | A method on a function value |
| Fits Zirk | `...` already means spread in calls | Callables only support `.clone()` today |
| Grammar | One new form, valid only on `next` | None |
| Tools | Parser, formatter, and editor grammars change | Completion only |
| Growth | Could later allow replacing one argument by name | Needs a second method |

`next(...)` costs a little more to build and is easier to read and learn. Both forms compile to the same code. `next()` is rejected as an option: today it is a useful missing-argument error. The forwarded values are the ones received, defaults already applied, labels and variadics kept. Replacing arguments stays out of the first version.

### D2. Read the decorators of own members (approved)

```zirk
fn dec Controller(prefix: String) {
    class(target) { match target.transform { Augment(builder) => {
        for member in target.members {
            for applied in member.decorators {
                if applied.name == "Get" { /* prefix + the value of `path` */ }
            }
        }
    } _ => {} } }
}
```

The specification forbids inspecting "another declaration". This amends it: the members of the decorated class are part of the target, including the identity and evaluated arguments of their decorators. Sibling classes stay invisible. Identity must be the resolved declaration, not its text, so that an imported or renamed decorator is still recognized; the comparison above is illustrative and its final form belongs to the approved requirement. The cache key of the class must include its members' applications.

### Decorators in packages

A new versioned section carries the source text of the exported decorators, of the private declarations they reach by name, and of the bodies of the public functions they call. The consumer adds that text to the package's generated API modules. Name resolution, isolation of private names, purity, limits, and diagnostics then work as for a source package, with no second implementation, and the package cannot vouch for its own purity.

Alternatives:
- Store the checked declarations as a syntax tree, like `generic_templates`. That was the first plan. It reveals the same code, ties the format to the compiler's syntax tree, and needs its own handling of names and spans.
- A separate typed decorator IR. It would hide more of the source, but it is a second language to version, verify, and interpret.

Source packages come first because they need only name resolution.

### D3. Custom validators

```zirk
fn valid_sku(value: String): Bool { return value.length == 8; }

@Post("/items") fn create(@Check(valid_sku) sku: String): HTTPResponse { /* ... */ }
```

`builder.add_validator` appears in `docs/DECORATOR_SEMANTICS.md` but is not delivered. Recommendation: start with route parameters, where the moment is clear (after conversion, before the handler, 400 on failure). Validation when a class is constructed changes what constructors may do and should be decided separately.

### D4. Generated methods that use fields

```zirk
@ToText class User { id: Int32; name: String; }
// generated: to_text(): String { return this.id.to_string() + " " + this.name; }
```

Recommendation: approve the goal, not yet the syntax. Names must refer to resolved symbols rather than text, as Lean and Scala 3 do, and generated names must be declared beforehand, as Swift does. A short experiment should precede requirements.

### D5. Library-defined metadata

```zirk
share metadata Job { name: String; every_seconds: Int32; }
// a decorator emits Job(...); the application reads a typed, fixed list of jobs
```

Today only the compiler's own schemas are accepted (route, provider, component, persistence). This is what would let libraries add queues, scheduled jobs, or tools without touching the compiler. It needs new syntax, an aggregation rule, and versioning between packages, so it goes last.

### `zirk expand`

It prints generated declarations with the decorator and line that produced them. The data exists; a printer from the syntax tree to source does not, since the formatter works on tokens. Start with `zirk expand FILE` and `--decorator NAME`.

### Left out, with the reason

| Proposal | Reason |
| --- | --- |
| Declared capabilities (`InspectFields` and similar) | Decorators have no host permissions, and the compiler can see what they use. It adds syntax without adding safety. |
| New typed decorator IR | See "Decorators in packages". |
| Decorators removed outside development builds | The same source would behave differently between builds. |
| Rebuilt incremental cache | A per-application cache exists. Measure a project with 1,000 applications first. |
| `zirk build --profile-decorators` | Useful only once there is a slow case to explain. |
| Tests with 10,000 applications | Use 100 and 1,000 until a real project is near that size. |
| Specialized continuations | Stage 2 removes the measured cost without them. |
| Combining `Around` with other wrapper forms | It complicates order and errors, and separate decorators already compose. |

## Risks / Trade-offs

- [Routes that were silently ignored now stop the build] → The diagnostic names the route, the reason, and a supported form; the release notes say so.
- [Static layers change evaluation order or error propagation] → Run the existing wrapper parity suite natively and interpreted, and compare both strategies before removing the old one.
- [More code per application] → Record executable size at 100 and 1,000 applications; consider a shared body if it grows disproportionately.
- [Package format tied to the syntax tree] → Version the section and reject unknown versions with a request to rebuild the package.
- [Overlap with open work in the same crates] → Start after that work settles and take one stage at a time.

## Migration Plan

Each stage is delivered and can be reverted alone. Stage 1 may reject programs that compiled; no other specified stage changes accepted programs. Older `.zpkg` artifacts stay valid. An older compiler rejects an artifact that contains the new section.

## Open Questions

- Whether to raise the limit of three wrappers, to be answered with the numbers from Stage 2.
