# Standard library and built-in types

For the packaged APIs, ask the compiler: `zirk api std.path`,
`zirk api std.fs File`, `zirk api std.json`, `zirk api std.http`. Built-in
types have no source declarations, so their members are listed here; each
program below is run by the test suite.

## String

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut text = "Hello, Zirk";
println(text.length);
println(text.contains("Zirk"));
println(text.starts_with("He"));
println(text.ends_with("lo"));
println(text.replace("Hello", "Hi"));
println(text.to_uppercase());
println(text.to_lowercase());
println(text.substring(0, 5));
println(text.find("Zirk") ?? -1);
println("  pad  ".trim());
println("".is_empty());
println("a,b,c".split(","));
println(text[0]);
println(text[-1]);
println(text[0:5]);
println("é".byte_length);
```

<!-- zirk:output -->
```text
11
true
true
false
Hi, Zirk
HELLO, ZIRK
hello, zirk
Hello
7
pad
true
[a, b, c]
H
k
Hello
2
```

Also `trim_start`, `trim_end`, `chars`, and `bytes`. Strings have no `<` or
`>`; compare with `==` and `!=`. `for c in text` visits each character.

## Numbers and conversion

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

println(Int32.parse("12") ?? 0);
println(Int32.parse("twelve") ?? -1);
println(Int32(3.9));
println(Float64(3) / Float64(2));
println(12.to_string() + " items");
inmut wide: Int64 = 5;
println(Int32(wide) + 1);
```

<!-- zirk:output -->
```text
12
-1
3
1.5
12 items
6
```

`Int32("12")` is rejected: text is parsed, not converted.

## List and Array

`List<T>` grows; `Array<T>` has a fixed length. A literal `[1, 2]` is an
`Array` unless a `List` type is expected.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;
import { Array, List } from std.collections;

inmut xs: List<Int32> = [3, 1, 2];
xs.add(5);
xs.insert(0, 9);
println(xs.remove(9));
println(xs);
xs.sort();
println(xs);
xs.reverse();
println(xs);
println(xs.length);
println(xs.is_empty);
println(xs.contains(2));
println(xs[0] + xs[-1]);
println(xs.first() ?? 0);
println(xs.last() ?? 0);
println(xs.get(99) ?? -1);
println(xs.pop() ?? 0);
println(xs.sum());
println(xs.count());

inmut doubled = xs.map((x: Int32): Int32 => x * 2);
println(doubled);
println(xs.filter((x: Int32): Boolean => x > 2));
println(xs.reduce(0, (total: Int32, x: Int32): Int32 => total + x));
xs.for_each((x: Int32): Void => { println("item {x}"); });

inmut copy = xs.clone();
copy.add(100);
println(xs.length);

inmut slots: Array<Int32> = Array(2);
slots[0] = 7;
println(slots);
```

<!-- zirk:output -->
```text
true
[3, 1, 2, 5]
[1, 2, 3, 5]
[5, 3, 2, 1]
4
false
true
6
5
1
-1
1
10
3
[10, 6, 4]
[5, 3]
10
item 5
item 3
item 2
3
[7, 0]
```

`sort`, `reverse`, `add`, and `insert` change the list and return nothing (or,
for `remove`, whether it removed). Assigning a list shares it; `clone()` copies.
`inmut` prevents rebinding the name, not changing the contents. Arrays and
lists have no `join`, `find`, or `any`.

## Map and Set

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;
import { Map, Set } from std.collections;

inmut ages: Map<String, Int32> = Map();
ages.set("ann", 30);
ages.set("bob", 25);
println(ages.length);
println(ages.contains_key("bob"));
println(ages.get("zed") ?? -1);
for name in ages.keys() {
    println("{name} {ages.get(name) ?? 0}");
}
println(ages.remove("bob"));
println(ages.values());

inmut seen: Set<Int32> = Set();
println(seen.add(1));
println(seen.add(1));
println(seen.contains(1));
println(seen.length);
```

<!-- zirk:output -->
```text
2
true
-1
ann 30
bob 25
true
[30]
true
false
true
1
```

`ages["ann"]` also reads an entry, but throws a `RuntimeError` when the key is
missing; prefer `get`, which returns `null`. Write with `set` only.

Both keep insertion order. `Deque`, `Queue`, `Stack`, and `PriorityQueue` are
also in `std.collections`.

## Tuples

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut pair = (1, "one");
inmut (number, name) = pair;
println("{number} {name}");
println(pair[0]);
```

<!-- zirk:output -->
```text
1 one
1
```

Read one element by position with `pair[0]`; `pair.0` does not parse.

## Dates and durations

`Date`, `Time`, `DateTime`, and durations such as `250ms` or `2h` need no
import. Import a name from `std.time` if you want it explicit.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;

inmut start = Date(2026, 1, 31);
println(start + 2);
println(start.year);
println(start < Date(2026, 3, 1));
println(250ms);
```

<!-- zirk:output -->
```text
2026-02-02
2026
true
250ms
```

## JSON

A class that says `implements JSONCodec<Itself>` gets `encode_json` and
`decode_json`. They work on a `Dynamic` value; `JSON.stringify` and
`JSON.parse` move between it and text. In a string literal, write braces as
`\{` and `\}`.

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;
import { JSON, JSONCodec } from std.json;

class User implements JSONCodec<User> {
    name: String;
    age: Int32;
    construct(name: String, age: Int32) {
        this.name = name;
        this.age = age;
    }
}

try {
    inmut text = JSON.stringify(User.encode_json(User("ann", 30)));
    println(text);
    inmut back: User = User.decode_json(JSON.parse(text));
    println(back.age);
} catch JsonConversionError(problem) {
    println("bad JSON");
}
```

<!-- zirk:output -->
```text
{"name":"ann","age":30}
30
```
