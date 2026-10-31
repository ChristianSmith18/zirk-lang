# Generated Diagnostics

Decorators emit `target.error`, `target.warning`, and `target.note` against a concrete target or argument span. They cannot suppress compiler diagnostics.

An error from generated code retains its generated-source location and adds
related source locations for the decorator application and each explicit
expansion step. CLI text and JSON output, LSP related information, and browser
diagnostic responses expose these origins. Dependency errors name missing
decorators; order errors suggest moving source; cycle errors print every edge;
public conflicts identify both origins.

Stable diagnostics retain severity, code, location, cause, repair guidance,
and related origins. Generated source spans also remain attached to portable IR
and native debug locations. Local `.zpkg` v1 artifacts carry the structured
decorator origin graph and validate all generated-declaration references before
exposing package metadata.

---

**Previous:** [← Decorator Erasure and Generated Descriptors](07-reflection-retention.md) · **Next:** [ Security and Permissions](09-security-and-permissions.md)
