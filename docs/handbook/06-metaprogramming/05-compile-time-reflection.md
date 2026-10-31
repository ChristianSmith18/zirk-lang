# Compile-Time Reflection

Decorators inspect typed declarations through the target-specific Syntax API; they do not receive the compiler's private AST. All compiler-provided values originate in visible target bindings or match payloads. General `comptime {}` remains excluded.

A generic decorator expands once against its declaration and constraints, then specializes normally. Explicitly generated decorator applications enter a bounded later round; generated declarations are not decorated implicitly. Structural cycle detection and resource limits stop recursive expansion.

Project builds incrementally cache detached compile-time events by compiler/API
version, decorator and helper source, typed arguments and target metadata,
project identity, and project-global configuration. Only entries from a fully
validated expansion are reused. Corrupt or mismatched entries cause
recomputation, and ordinary semantic checking still runs after a hit. The
current Syntax API exposes no protected host effects to decorators; `.zkinit`
has no separate build permission phase.

---

**Previous:** [← Syntax API](04-syntax-api.md) · **Next:** [ Runtime Reflection](06-runtime-reflection.md)
