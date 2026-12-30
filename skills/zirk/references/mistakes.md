# Habits from other languages

Every program here is rejected, unless its output follows it. The table's code comes first; a parse error
can bring further ones after it. The table in
[SKILL.md](../SKILL.md) gives the Zirk form of each.

## Declarations with other keywords

<!-- zirk:reject E0401 -->
```zirk
let x = 1;
```

## `function`

<!-- zirk:reject E0401 -->
```zirk
function f() {}
```

## Importing `println` from `std.io`

<!-- zirk:reject E0401 -->
```zirk
import { println } from std.io;

println("hi");
```

## Renaming an import with `as`

<!-- zirk:file geometry.zrk -->
```zirk
share fn area(width: Int32): Int32 { return width * width; }
```

<!-- zirk:reject E0301 -->
```zirk
import { area as size } from "./geometry";
```

## Arrow return type

<!-- zirk:reject E0305 E0301 -->
```zirk
fn one() -> Int32 {
    return 1;
}
```

## Other type names

<!-- zirk:reject E0402 -->
```zirk
inmut name: string = "Ann";
```

## Template literals

<!-- zirk:reject E0201 E0301 -->
```zirk
inmut n = 1;
inmut text = `n=${n}`;
```

## Single-quoted text

<!-- zirk:reject E0432 -->
```zirk
inmut text = 'abc';
```

## `===`

<!-- zirk:reject E0301 -->
```zirk
inmut a = 1;
if a === 1 {}
```

## Untyped lambda with nothing around it to type it

<!-- zirk:reject E0402 -->
```zirk
inmut inc = (x) => x + 1;
```

## `fn` on a method

<!-- zirk:reject E0301 -->
```zirk
class Counter {
    fn get(): Int32 { return 1; }
}
```

## `?` propagation

<!-- zirk:reject E0301 -->
```zirk
fn read(): Result<Int32, String> { return Ok(1); }

fn twice(): Result<Int32, String> {
    inmut n = read()?;
    return Ok(n * 2);
}
```

## `interface`

<!-- zirk:reject E0301 -->
```zirk
interface Named {
    name: String;
}
```

## `new`

<!-- zirk:reject E0401 -->
```zirk
class User {}

inmut user = new User();
```

## `self`

<!-- zirk:reject E0401 -->
```zirk
class User {
    id: Int32 = 1;
    get(): Int32 { return self.id; }
}
```

## `await`

<!-- zirk:reject E0318 -->
```zirk
fn load(): Int32 { return 1; }

fn run(): Void {
    inmut n = await load();
}
```

## Reassigning `inmut`

<!-- zirk:reject E0404 -->
```zirk
inmut total = 1;
total = 2;
```

## `push`

<!-- zirk:reject E0426 -->
```zirk
import { List } from std.collections;

inmut xs: List<Int32> = List();
xs.push(1);
```

## Adding a number to text

<!-- zirk:reject E0403 -->
```zirk
inmut label = "n: " + 1;
```

## Text as a condition

<!-- zirk:reject E0403 -->
```zirk
inmut text = "a";
if text {}
```

## Integer division into an integer

<!-- zirk:reject E0403 -->
```zirk
inmut n: Int32 = 7 / 2;
```

## Writing a `Map` entry by index

<!-- zirk:reject E0452 -->
```zirk
import { Map } from std.collections;

inmut ages: Map<String, Int32> = Map();
ages["ann"] = 30;
```

## Writing a captured variable

<!-- zirk:reject E0417 -->
```zirk
fn count(): Void {
    mut n = 0;
    inmut step = (): Void => { n += 1; };
}
```

## Shadowing

<!-- zirk:reject E0431 -->
```zirk
inmut x = 1;
if true {
    inmut x = 2;
}
```

## Bare variants in `match`

<!-- zirk:reject E0485 -->
```zirk
enum Color { Red, Green }

inmut color = Color.Red;
match color {
    Red => {},
    Green => {},
}
```

## `spawn` outside `concurrent`

<!-- zirk:reject E0468 -->
```zirk
fn work(): Void {}

fn start(): Void {
    spawn work();
}
```

## A value that fits two members of a union

Store it in a variable of the member's type first. The help suggests `as`,
which does not compile for contracts yet.

<!-- zirk:reject E0403 -->
```zirk
contract Named { name(): String; }
contract Priced { price(): Int32; }

class Book implements Named, Priced {
    name(): String { return "Dune"; }
    price(): Int32 { return 12; }
}

inmut item: Named | Priced = Book();
```

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

contract Named { name(): String; }
contract Priced { price(): Int32; }

class Book implements Named, Priced {
    name(): String { return "Dune"; }
    price(): Int32 { return 12; }
}

inmut priced: Priced = Book();
inmut item: Named | Priced = priced;
if item is Priced { println(item.price()); }
```

<!-- zirk:output -->
```text
12
```

## Printing an object literal

A class instance prints as `Point(x: 1)`. An object literal typed by a contract
has no text form; print its fields.

<!-- zirk:reject E0403 -->
```zirk
import { println } from std.io::stdout;

contract Shape { sides: Int32; }

inmut square: Shape = { sides: 4 };
println(square);
```
