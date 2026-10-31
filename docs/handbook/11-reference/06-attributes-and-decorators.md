# Attributes and Decorators

Normative built-in test attributes include `@test`, `@e2e`, and `@bench` in their required file contexts. User decorators use `fn dec`; grouped contiguous applications use `repeatable fn dec`.

The only target blocks are `class`, `attribute`, `function`, `method`, and `parameter`. Expansion uses `match target.transform` with `Inspect`, `Augment`, and `Wrap`; executable wrapping uses `match target.wrap` with `Before`, both `After` forms, `Catch`, or exclusive `Around`. All payload bindings are explicit and `_` consumes exactly one position.

Applications evaluate top-to-bottom and compose with the nearest decorator innermost. `requires decorators [...]`, `before decorators [...]`, and `after decorators [...]` validate different-decorator relationships without reordering. Self-references, cycles, unsupported targets, noncontiguous repeatable groups, public conflicts, and implicit compiler variables are errors.

The current compile-time executor has no host permissions and rejects external
effects; `.zkinit` requirements do not authorize build-time filesystem,
network, or process calls. Decorators are erased; runtime needs use explicitly
generated ordinary descriptors or registries. See [Zirk Decorator
Semantics](../../DECORATOR_SEMANTICS.md).

The current compiler inspects all five targets, materializes public class
fields/contracts/descriptors and typed static registries, and wraps functions
and concrete methods with `Before`, `After`, and supported `Around` layers.
Attribute decorators can generate non-empty checks for `String` fields;
parameter decorators can generate minimum checks for `Int32` values. `Catch`
handles declared `throws` types on functions and concrete methods, with
recovered and rethrown effects checked again by ordinary semantics. Project
builds cache validated compile-time events. Native/browser output, diagnostic,
and generated public-symbol parity is tested for all five targets and supported
wrappers. Generic and variadic `Around` retains callable signatures and
forwards spread arguments. Repeatable runtime wrappers bind supported scalar
literals into distinct typed layers. Local `.zpkg` v1 artifacts carry typed
API, portable IR, source maps, documentation, and decorator provenance; remote
registries and signed publication remain unimplemented.

---

**Previous:** [← Grammar Summary](05-grammar-summary.md) · **Next:** [ Diagnostic Codes](07-diagnostic-codes.md)
