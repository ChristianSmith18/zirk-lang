# Errors, exceptions, and compiler defects

## Reading a diagnostic

`zirk check --json` gives an array of objects with `severity`, `code`,
`message`, `location`, `cause`, `help`, and `related`. Codes starting with `E`
stop compilation; codes starting with `W` are warnings. Codes are stable, so
search for one rather than for its text.

## Exceptions

A thrown value is a class implementing `Throwable` with these four methods. A
function that lets one out lists it after `throws`; the compiler rejects an
exception that is neither caught nor declared, at the top level too.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

class Overdrawn implements Throwable {
    inmut missing: Int32;
    construct(missing: Int32) { this.missing = missing; }
    message(): String { return "short by {this.missing}"; }
    code(): String { return "OVERDRAWN"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

fn withdraw(balance: Int32, amount: Int32): Int32 throws Overdrawn {
    if amount > balance {
        throw Overdrawn(amount - balance);
    }
    return balance - amount;
}

try {
    println(withdraw(10, 3));
    println(withdraw(10, 30));
} catch Overdrawn(problem) {
    println("{problem.code()}: {problem.message()}");
} finally {
    println("done");
}
```

<!-- zirk:output -->
```text
7
OVERDRAWN: short by 20
done
```

<!-- zirk:reject E0434 -->
```zirk
class Failure implements Throwable {
    message(): String { return "failed"; }
    code(): String { return "F"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

fn work(): Void {
    throw Failure();
}
```

Runtime failures such as arithmetic overflow are `RuntimeError` values that
need no declaration and can be caught:

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

try {
    inmut big: Int32 = 2147483647;
    println(big + 1);
} catch RuntimeError(problem) {
    println(problem.code());
}
```

<!-- zirk:output -->
```text
E_ARITHMETIC_OVERFLOW
```

An index out of bounds is not catchable: it ends the program. Check the length,
or use `get`.

An `Error` result ignored in statement position is thrown. A non-`Throwable`
error arrives as a `NativeError`:

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

fn save(): Result<Int32, String> {
    return Error("disk full");
}

try {
    save();
} catch Throwable(problem) {
    println(problem.message());
}
```

<!-- zirk:output -->
```text
disk full
```

## Resources

A class implementing `Resource<E>` is closed automatically when acquired with
`match ... with`.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

class OpenError implements Error {
    message(): String { return "cannot open"; }
    code(): String { return "OPEN"; }
    cause(): Error? { return null; }
}

class Session implements Resource<OpenError> {
    private mut closed: Boolean = false;

    close(): Result<Void, OpenError> {
        this.closed = true;
        println("closed");
        return Ok(this.nothing());
    }

    is_closed(): Boolean { return this.closed; }

    private nothing(): Void { return; }
}

fn open(): Result<Session, OpenError> {
    return Ok(Session());
}

match open() with session {
    Ok(session) => { println("open"); }
    Error(problem) => { println(problem.message()); }
}
```

<!-- zirk:output -->
```text
open
closed
```

## Compiler defects

These are bugs in the compiler, not rules of Zirk.

After comparing a variable with a literal, the compiler rejects ordinary uses
of that variable inside the branch: printing it, operators, and members. The
same happens to a `Boolean` variable used as a condition. Compute what you need
before the `if`, or pass the variable to a function.

<!-- zirk:reject E0403 -->
```zirk
import { println } from std.io::stdout;

inmut n: Int32 = 1;
if n == 1 {
    println(n + 1);
}
```

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut n: Int32 = 1;
inmut next = n + 1;
if n == 1 {
    println(next);
}
```

<!-- zirk:output -->
```text
2
```

A method cannot name one of your exceptions after `throws`; the compiler says
that it "cannot be thrown", even though it can. Throw it from a function, as in
the first example above, or declare the method with `throws Throwable` and catch
`Throwable`.

<!-- zirk:reject E0403 -->
```zirk
class Low implements Throwable {
    message(): String { return "low"; }
    code(): String { return "LOW"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

class Account {
    withdraw(): Int32 throws Low {
        throw Low();
    }
}
```

An exception class that leaves out `message()`, `code()`, or `cause()` passes
the check and then makes the compiler panic. Write all four methods.

`a < b` followed later in the file by `> (` is read as type arguments and gives
E0301. Store the parenthesized value in a variable first.

`reverse()` on an empty list ends the program. Check `is_empty()` first.

`zirk check` accepts the following, and compiling them fails with `E0508` or a
compiler panic.

- A generic function that returns an element of a generic collection, such as
  `fn first<T>(items: List<T>): T`.
- Slicing a `List` (`list[1:3]`).
- `sort()` on a list of `String`.
- Sending an arithmetic expression on a channel, `results.send(n * n)`.
- `String(x)` of a fractional value; interpolate the value itself, `"{x}"`.
- A computed argument after another argument, as in `list.insert(0, n + 1)`,
  `text.substring(a, n + 1)`, or `Shape.Tag("a", n + 1)`. Store the result in a
  variable first.
