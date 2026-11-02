# Decorators

Decorators inspect declarations and generate or wrap validated syntax during compilation. Their public contract publishes configuration parameters, supported targets, ordering dependencies, generated API, inferred effects, diagnostics, and build-permission requirements.

> **Current implementation:** inspection works for class, attribute, function,
> method, and parameter targets. Class augmentation currently supports public
> initialized public members, methods copied from checked helpers, compatible
> contracts, immutable descriptors, and ordered typed registries. Function
> and concrete-method wrappers support `Before`, `After`, `Around`, and
> one-shot result replacement. Typed `Catch` handles declared `throws` types
> and keeps rethrown variants visible. Class decorators can aggregate detached
> entries into a typed static list. String attributes support non-empty and
> minimum/maximum length checks. Parameter validators cover built-in integer,
> binary-float, and Decimal families on functions, methods, initializers, and
> lambdas.
> Explicit generated
> applications run in bounded later rounds, and project builds cache validated
> expansion events. Diagnostics carry origins through CLI, LSP, and browser
> responses. `Around` retains generic constraints/defaults and forwards
> variadic arguments with explicit spread. Repeatable wrappers bind supported
> bounded immutable scalar, list, map, and typed-record values into one runtime
> layer per application. Runtime captures, handles, and effects fail closed.
> forwarding `Around` layers that call `next` once with the complete signature
> are inlined to direct expression calls, removing callable captures from
> each invocation; dynamic bodies retain the general callable path. Native/browser
> output, diagnostic, and generated public-symbol parity is covered for all
> five targets and supported wrapper forms. Local `.zpkg` v1 creation,
> verification, artifact-backed imports, and package-to-package linking with
> API/ABI identity checks include typed API and provenance. Signed immutable
> publication and resolution work with local-directory and Git registries,
> with trust-bound locks/caches and verification before `.zpkg` decoding.
> Imported generated-API diagnostics can point back to package decorator
> origins. Browser requests accept caller-supplied signed `.zpkg` graphs and support generated members, generic functions/methods, and transitive generic calls. Non-generic IR linking, generic constructors, and generic contract methods remain excluded. Local TLS fixtures cover HTTPS publication and yank/unyank; interoperability with an independently hosted registry remains unverified.

```zirk
@Authorized(Role.Admin)
@Cached(5.minutes)
fn report(): Result<Report, ReportError> {
    // ...
}
```

Expressions evaluate top-to-bottom, while the closest decorator is the innermost wrapper. The example composes as `Authorized(Cached(report))`; the compiler never silently reorders it.

Every generated declaration is resolved, typed, checked for effects and safety, and source-mapped. A decorator cannot weaken a public signature or suppress compiler errors. Its application is erased after expansion unless it explicitly generates an ordinary runtime descriptor or registry.

---

**Previous:** [← Metaprogramming](README.md) · **Next:** [ fn dec](02-fn-dec.md)
