---
name: zirk
description: Write, check, and repair programs in the Zirk language (.zrk files, .zkinit projects, the zirk command). Use before writing or editing any Zirk code, and when a zirk diagnostic needs fixing. Zirk looks like TypeScript, Rust, and Kotlin but differs from all three.
license: Apache-2.0
---

# Writing Zirk

Zirk is a statically typed, compiled language. Source files end in `.zrk`. Do
not guess from other languages: check every program with the compiler.

Code blocks here are complete programs with their output, programs the compiler
rejects, or fragments, as the hidden comment above each one says.

## The loop

1. Write the program.
2. `zirk check main.zrk --json` validates it without running anything. A clean
   check prints nothing and exits 0. Otherwise it prints a JSON array and exits
   1 if any entry has `"severity":"error"`. Each entry has `code`, `message`,
   `location` (`file`, `line`, `column`), `cause`, and often `help`.
3. Fix the first error first; later ones often follow from it. Check again.
4. `zirk run main.zrk` compiles and runs. Do this too: a few defects appear
   only at this step (see "Compiler defects").

`zirk check` also accepts a project directory. `zirk build main.zrk` writes a
native executable under `build/`. In a project, `zirk test` runs the tests and
`zirk lint` reports likely mistakes; see
[references/projects.md](references/projects.md).

To look things up instead of guessing:

- `zirk api std.path Path` lists the public API of a standard package, a file,
  or a project (`zirk api .`). Packages: `std.io`, `std.collections`,
  `std.time`, `std.fs`, `std.path`, `std.environment`, `std.json`, `std.net`,
  `std.http`, `std.terminal`, `std.testing`. Add `--json` for data.
- `zirk info main.zrk:12:8` describes the name at line 12, column 8: type,
  signature, documentation, and definition.

Members of built-in types (`String`, `List`, `Map`, ...) are not listed by
`zirk api`; see [references/library.md](references/library.md).

## A complete program

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;
import { List, Map } from std.collections;

contract Priced {
    price(): Int32;
}

class Book implements Priced {
    inmut title: String;
    private inmut cents: Int32;

    construct(title: String, cents: Int32) {
        this.title = title;
        this.cents = cents;
    }

    price(): Int32 {
        return this.cents;
    }
}

enum Order {
    Empty,
    Filled(total: Int32),
}

fn order(books: List<Book>): Order {
    mut total: Int32 = 0;
    for book in books {
        total += book.price();
    }
    return total == 0 ? Order.Empty : Order.Filled(total);
}

fn describe(result: Order): String {
    return match result {
        Order.Empty => "nothing to pay",
        Order.Filled(total) => "total: {total}",
    };
}

inmut books: List<Book> = List();
println(describe(order(books)));
books.add(Book("Dune", 900));
books.add(Book("Ubik", 700));
println(describe(order(books)));

inmut stock: Map<String, Int32> = Map();
stock.set("Dune", 3);
println("Dune: {stock.get("Dune") ?? 0}, Emma: {stock.get("Emma") ?? 0}");
```

<!-- zirk:output -->
```text
nothing to pay
total: 1600
Dune: 3, Emma: 0
```

## Structure and execution

A file holds imports, declarations, and statements. **The statements at the top
level are the program.** They run in order. `fn main` is an ordinary function:
declaring it runs nothing until you call it.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

fn main(): Void {
    println("inside main");
}

println("top level");
main();
```

<!-- zirk:output -->
```text
top level
inside main
```

A named function cannot see top-level variables: pass them as parameters. A
lambda written at the top level can capture them.

<!-- zirk:reject E0401 -->
```zirk
inmut limit = 10;

fn over(n: Int32): Boolean {
    return n > limit;
}
```

Import another file with a relative path, without the extension. Only `share`
declarations can be imported.

<!-- zirk:file geometry.zrk -->
```zirk
share fn area(width: Int32, height: Int32): Int32 {
    return width * height;
}
```

<!-- zirk:run -->
```zirk
import { area } from "./geometry";
import { println } from std.io::stdout;

println(area(3, 4));
```

<!-- zirk:output -->
```text
12
```

Imports always name members in braces. `println` comes from
`std.io::stdout`, or use `import { stdout } from std.io;` and call
`stdout.println`. Errors go to `std.io::stderr`; `read_line` comes from
`std.io::stdin` and returns `String?`, `null` when the input ends. An import is renamed with an arrow:
`import { area -> size } from "./geometry";`.

A single file needs no manifest. A project has a `.zkinit` file:

<!-- zirk:fragment -->
```text
project {
    name: "shop";
    version: "0.1.0";
    type: application;
    entry: "src/main.zrk";
}
```

## Values and types

- `inmut x = 1;` cannot be reassigned, `mut x = 1;` can. There is no `let`,
  `var`, or `const`. Parameters are immutable. An inner block cannot reuse an
  outer name.
- Types: `Int8` to `Int128`, `UInt8` to `UInt128`, `Float16` to `Float128`,
  `Decimal` (exact), `Boolean`, `String`, `Char`, `Void`. Integer literals
  default to `Int32`; fractional literals are exact decimals.
- `/` between integers gives a `Decimal`, not a truncated integer. Convert with
  `Int32(a / b)`. `%` is the remainder. `**` is exponentiation.
- No implicit narrowing: convert with the target type, `Int32(x)`. A
  collection's `length` is `UInt64`; a `String`'s is `Int32`.
- `{expression}` inside a string interpolates. There are no backticks, and
  `${x}` prints a literal `$`. Single quotes are one `Char`.
- `if` needs a `Boolean`. Conditions need no parentheses.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut half = 7 / 2;
inmut whole = Int32(7 / 2);
println("{half} {whole} {7 % 2}");

mut sum = 0;
for i in 0..4 {
    sum += i;
}
println(sum);
for (mut i = 0; i < 2; i++) {
    println("step {i}");
}
println(0..=3);
```

<!-- zirk:output -->
```text
3.5 3 1
6
step 0
step 1
0..=3
```

`0..4` stops before 4; `0..=4` includes it. `while`, `loop`, `break`, and
`continue` work as usual.

## Classes, contracts, enums

Methods have no `fn`. The constructor is `construct`. Create objects without
`new`. Use `this`, not `self`. Members are public unless marked `private` or
`protected`. An `inmut` field is set only by the constructor. `extends` gives
single inheritance; replacing a method needs `#override` on the line above it.
`contract` plays the role of an interface; `trait` adds default methods. There
are no `struct`, `record`, or `impl`.

In a `match`, write enum variants qualified (`Order.Empty`). A bare name in a
pattern is a new variable that matches anything.

## Errors and absent values

`T?` is `T` or `null`. Use `?.`, `??`, or `match` with a `null` arm.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

class User {
    name: String;
    construct(name: String) { this.name = name; }
}

fn greet(user: User?): String {
    return match user {
        null => "nobody",
        found => "hello {found.name}",
    };
}

println(greet(User("Ann")));
println(greet(null));
```

<!-- zirk:output -->
```text
hello Ann
nobody
```

`Result<T, E>` is `Ok(value)` or `Error(problem)`. How you use it decides what
happens:

- `match` on it, or keep it in a variable typed `Result<T, E>`: both cases stay.
- Use it where a plain value is needed: `Ok(v)` becomes `v` and any error
  becomes `null`, so the type is `T?` and `??` supplies a fallback.
- Call it as a statement and ignore it: an `Error` is **thrown**. Write
  `_ = call();` to discard both cases.

There is no `?` operator.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

fn half(n: Int32): Result<Int32, String> {
    if n % 2 != 0 {
        return Error("{n} is odd");
    }
    return Ok(Int32(n / 2));
}

match half(3) {
    Ok(value) => println(value);
    Error(problem) => println(problem);
}
println(half(8) ?? -1);
println(half(3) ?? -1);
_ = half(5);
```

<!-- zirk:output -->
```text
3 is odd
4
-1
```

Exceptions are classes implementing `Throwable`, declared with `throws` and
caught with `catch Type(name)`. See
[references/errors.md](references/errors.md).

## Concurrency

Work runs inside a `concurrent { }` block, which ends only when its branches
end. Each binding in the block is a branch, and its name is readable after the
block. There is no `async` or `await`.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

fn load(n: Int32): Int32 {
    Timer.sleep(5ms);
    return n * 10;
}

concurrent {
    inmut a = load(1);
    inmut b = load(2);
}
println(a + b);
```

<!-- zirk:output -->
```text
30
```

Channels, bounded fan-out, threads, and mutexes are in
[references/concurrency.md](references/concurrency.md).

## Permissions

Reading the environment or files and using the network need the user's consent,
per exact resource. With a terminal, `zirk run` asks. Without one (an agent, CI,
a pipe) it denies without asking: the program keeps running, a warning goes to
standard error, and the call returns an `Error`. Always give such calls a
fallback or a `match`. Never try to grant consent yourself. See
[references/projects.md](references/projects.md).

## Habits that fail

| Instead of | Code | Write |
| --- | --- | --- |
| `let x = 1;`, `const`, `var` | E0401 | `inmut x = 1;` or `mut x = 1;` |
| `function f()`, `fun f()` | E0401 | `fn f(): Void {}` |
| `import { println } from std.io;` | E0401 | `from std.io::stdout` |
| `import { a as b }` | E0301 | `import { a -> b }` |
| `fn f() -> Int32` | E0305 | `fn f(): Int32` |
| `i32`, `string`, `number` | E0402 | `Int32`, `String` |
| `` `n=${n}` `` | E0201 | `"n={n}"` |
| `'text'` | E0432 | `"text"` |
| `a === b` | E0301 | `a == b`, or `a is b` for identity |
| `(x) => x + 1` | E0301 | `(x: Int32): Int32 => x + 1` |
| a method declared with `fn` | E0301 | `name(): Type {}` |
| `f()?`, `value!` | E0301 | `match`, or `??` |
| `interface` | E0301 | `contract` |
| `new User()` | E0401 | `User()` |
| `self.name` | E0401 | `this.name` |
| `await f()` | E0318 | `concurrent { }` |
| reassigning `inmut` | E0404 | declare it `mut` |
| `list.push(x)` | E0426 | `list.add(x)` |
| `"n: " + 1` | E0403 | `"n: {1}"` |
| `if text { }` | E0403 | `if !text.is_empty() { }` |
| `inmut n: Int32 = 7 / 2;` | E0403 | `Int32(7 / 2)` |
| `map["key"] = v` | E0452 | `map.set("key", v)` |
| changing a captured `mut` in a lambda | E0417 | return the new value |
| reusing an outer name in a block | E0431 | pick another name |
| a bare variant in `match` | E0485 | `Color.Red` |
| `spawn` outside `concurrent` | E0468 | put it inside |

Each row is shown as a rejected program in
[references/mistakes.md](references/mistakes.md).

## Compiler defects

Some valid programs are refused. These are bugs, not rules of the language. The
most common one: a method that declares `throws` with your own exception gives
E0403; throw from a function instead. A message with `E0508`, or a compiler
panic, means you met another one. The known cases are listed in
[references/errors.md](references/errors.md). Tell the user when you do.

## Not available

Do not use these, even where Zirk's specification describes them: generators
(`fn gen`, `yield`), the pipe `|>`, the packages
`std.process`, `std.text`, `std.crypto`, `std.reflect`, `std.system`,
`std.thread`, and `std.sync`, and `Result` methods such as `map` or `unwrap`.
`Thread`, `Mutex`, `Channel`, `Timer`, and `Parallel` are built in and need no
import.
