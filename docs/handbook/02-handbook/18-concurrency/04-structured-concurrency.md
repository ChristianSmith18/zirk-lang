# Structured Concurrency

Concurrent branches belong to a lexical owner. That owner cannot finish while
child work is abandoned. Failure and cancellation propagate through the
structure, making lifetimes inspectable and cleanup deterministic. Use
`concurrent { }` to open that owner and `spawn` for a dynamic child; general
detach does not exist.

```zirk
concurrent {
    inmut profile = load_profile();
    inmut permissions = load_permissions();
}
println(profile);
```

Direct bindings are branches. Independent bindings start together; a binding
that reads another binding starts only after its dependency completes. The names
hoist after the closing brace. `spawn expr` returns `Job<T>` when a handle is
needed; `job.wait()` consumes that handle, while `job.cancel()` requests a
cooperative stop. Do either after the block, where the name is in scope. A
handle that reaches the end of that scope with neither is a compile error;
`_ = job;` discards it on purpose.

The top-level statements of the entry file are themselves a concurrent scope:
`spawn`, `Timer.after` and `Timer.every` may be written there directly.
Anywhere else, including a function or a lambda body, they belong inside a
`concurrent` block.
A branch may start others, with `spawn` in its body or in a binding's
initialiser; they belong to the same block, which waits for them too.

Every way out of the block closes it. An exception thrown by one of its own
statements cancels the branches and waits for their cleanup before it leaves;
what they fail with is suppressed by it. `return`, `break` and `continue` wait
for the branches, as reaching the end does.

The first unhandled child exception cancels siblings, waits for their cleanup,
and propagates with later failures suppressed. A returned `Result.Error` is an
ordinary completed value. Zirk does not yet provide a language-level detach or
service-transfer API. The runtime's detached-job and service supervisors are
internal foundations, not a way for application code to move work out of its
structured scope.

---

**Previous:** [← Concurrency and Parallelism](01-concurrency-vs-parallelism.md) · **Next:** [ `Timer`](15-timer.md)
