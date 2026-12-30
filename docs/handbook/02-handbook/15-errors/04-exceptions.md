# Exceptions

Exceptions represent unusual but recoverable control transfer. They are not the default mechanism for ordinary absence or validation failure.

```zirk
fn synchronize(): Void throws NetworkError | StorageError { ... }

try {
    synchronize();
} catch NetworkError(error) {
    retry(error);
} catch StorageError(error) {
    report(error);
}
```

An explicit `throw` must be caught or declared; public APIs write the complete
explicit set. Built-in safety failures belong to typed `RuntimeError`
subclasses and remain catchable without appearing in every signature. An
exception crosses frames while resource and `finally` cleanup still runs.

An implementation cannot throw what its declaration does not. A method that
implements a contract, overrides a method of a base class or fills an abstract
one is called through that declaration, so its `throws` may name only the
errors declared there, or subclasses of them. `Clone` declares no errors: a
`clone()` that can throw does not satisfy `Clone` or `T from Clone`. To fix it,
catch the error inside the method or add it to the declaration. Failures any
expression can raise, such as arithmetic overflow or an invalid cast, do not
count.

```zirk
contract Loader {
    load(): String throws StorageError;
}
```

## Tasks and field initializers

What a task throws leaves where its scope closes, so a `concurrent` block throws
what its bindings, its own statements and the tasks spawned in it can throw.
Handle it in a `try` around the block or declare it. A `try` around a `spawn`
does not receive it, and the requirement also holds when the job is waited for
inside the block, where `wait()` raises it first. The same applies to the tasks
spawned by the top-level statements of the entry file.

```zirk
fn refresh(): Void throws NetworkError {
    concurrent {
        _ = spawn download();
    }
}
```

A field initializer runs in the constructor, also when the constructor assigns
the field afterwards: every `construct` of the class declares what it throws,
and a class with a throwing initializer needs a `construct`. A `static` field
runs its initializer at each read and has nowhere to declare a failure, so its
initializer cannot throw.

## Callbacks of collection operations

A collection operation throws exactly what the function it is given declares,
and it does so at the call that receives the function. Handle it there or
declare it, as for a direct call of the function. A function that throws
nothing adds nothing; a named function brings its declared errors, and a lambda
the ones its body can throw.

```zirk
fn inverse(value: Int32): Int32 throws DivisionByZeroError {
    return 12 %value;
}

fn inverses(values: List<Int32>): List<Int32> throws DivisionByZeroError {
    return values.map(inverse);
}
```

This holds for every operation that takes a function (`map`, `filter`,
`for_each`, `reduce`, `flat_map`, `any`, `all`, `find`, `position`,
`partition`, `group_by`, `take_while`, `skip_while`, `inspect`, `sort_by`,
`sort_with`, `map_values`, `get_or_insert_with`, `.parallel`,
`Parallel.each` and `Concurrent.each`). `Concurrent.each_settled` keeps each
failure in its own outcome.
The same holds for the other built-in operations that run a function for their
caller: `Thread.run`, `Concurrent.protect`, the `with`, `read` and `write` of a
lock and `Once.get_or_init`. A lock the function held is released. For a lazy adapter such as
`values.iterator().map(inverse)`, the call that creates it is the one checked.
An operation that throws leaves its source collection as it was; a sort works
on a copy.

> **Implementation status:** declared exception sets participating in `Fn`
> compatibility is normative but not applicable yet — `Fn(...) => T` has no
> writable syntax in Zirk today (function-type annotations are rejected by
> the parser on purpose, decision D9); a closure's type is inferred locally
> and cannot be written as a parameter, return, or field type.

## API

The contract implemented by every thrown value: deeply immutable reference
identities with stable `message`, `code`, `cause`, and `stack_trace`.

> **Delivery caveat:** `Throwable.suppressed()` is implemented as an optional
> link for nested throws inside a `catch`; it does not yet report a resource
> close failure that occurs while another exception propagates. `stack_trace()`
> returns a cached placeholder string; real frame capture is not implemented.

### Methods

| Signature | Returns | Description | Status |
| --- | --- | --- | --- |
| `e.message()` | `String` | Human-readable failure description | implemented |
| `e.code()` | `String` | Stable machine-readable code | implemented |
| `e.cause()` | `Throwable?` | Underlying cause, or `null` | implemented |
| `e.suppressed()` | `Throwable?` | Next exception in the suppressed chain | implemented for nested throws in a `catch` |
| `e.stack_trace()` | `String` | Diagnostic stack-trace text | implemented as a placeholder; no frames are captured |
| `e.to_string()` | `String` | Default rendering | implemented |

Built-in safety failures are typed `RuntimeError` subclasses, catchable without
appearing in every signature; explicit `throw` must be caught or declared in a
`throws` set.

### Examples

```zirk
try {
    synchronize();
} catch NetworkError(error) {
    stdout.println("{error.code()}: {error.message()}");
    report(error.stack_trace());
} catch Throwable(error) {
    stdout.println("unhandled: {error.message()}");
}
```

## Stack exhaustion

A call that does not fit in the running stack raises `StackOverflowError`, a
`RuntimeError`, instead of crashing the process. It applies to the main
program, spawned tasks, parallel workers and `Thread.run`, and can be caught
like any other exception; if nothing catches it, the program reports stack
exhaustion and exits with a nonzero status. Tasks have much smaller stacks
than the main program, so the recursion depth they reach is correspondingly
lower.

---

**Previous:** [← Error Propagation](03-error-propagation.md) · **Next:** [ Typed catch](05-typed-catch.md)
