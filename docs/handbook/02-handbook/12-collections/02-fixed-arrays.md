# Fixed Arrays

Every Zirk array has a fixed length. This chapter focuses on declarations that
make that length part of the visible type or declaration contract. They suit
protocol fields, native layout, SIMD-adjacent data, and algorithms requiring
exact dimensions.

Unlike a dynamic collection, it cannot grow. `T[n]` is a type that knows its
length, so `Int32[3]` and `Int32[4]` are different types, and both are accepted
where an array of any length, `Array<T>`, is asked for.

```zirk
mut bytes: UInt8[16];
mut matrix: Decimal[4];
```

`T[n]` is the official explicit-size convention. `Array<T>(n)` remains a
supported construction alternative, and an array literal infers its fixed
length.

Fixed size does not waive bounds checking in safe code.

## Elements nobody wrote

`T[n]` without a value and `Array<T>(n)` give every element the default of `T`:
zero, `false`, the empty `String`, `null` for a nullable type, and for a `T[m]`
a new array of its own. Any other type, such as a class, a `List` or an
`Array<T>` of no fixed length, has no default, so both forms are refused for it:
write the elements, or use a nullable element. A generic body cannot know that
its `T` has a default, so it may not call `Array<T>(n)`; `Array<T?>(n)` and a
length written as `0` are accepted.

## Taking an array as `T[n]`

The same rule applies wherever a value meets a declared `T[n]`: a binding, an
assignment, an argument, a return, a field, an element of another collection or
of a tuple, an enum payload, a type argument, and `as`.

| The array has | What happens |
|---|---|
| `n` elements | it is shared, as any array assignment is |
| fewer | a **new** array of `n` elements: the ones given, then the default of `T` |
| more | an error |

The source is not changed, and writes to the new array are not seen through it.

`T[n]?` is an array of `n` elements that may be absent. The rule applies to one
that is given; declared without a value, it has none to read until one is
assigned.

A question converts nothing: `contains`, `remove` and a map or set lookup compare
an array as it is, so one of another length is simply not equal to any element.

Where the compiler knows the length, as with a literal or another `T[m]`, a
shorter array is reported with the warning `W0498` and a longer one does not
compile. For an array of unknown length, such as an `Array<T>`, a shorter one is
filled silently and a longer one raises `IndexOutOfBoundsError`, naming both
lengths. No declaration is needed for it, as for an index.

```zirk
import { println } from std.io::stdout;

fn total(values: Int32[3]): Int32 {
    return values[0] + values[1] + values[2];
}

fn main(): Void {
    inmut two: Array<Int32> = [1, 2];
    println(total(two)); // 3: taken as [1, 2, 0]
    println(two.length); // 2: the source is not changed

    inmut four: Array<Int32> = [1, 2, 3, 4];
    try {
        total(four);
    } catch IndexOutOfBoundsError(error) {
        println(error.message());
    }
}

main();
```

A type with no default value, such as a class, leaves nothing to fill with, so a
shorter array is an error. The same holds for a `T[n]` whose `T` is a type
parameter at the place the compiler checks it.

A position whose array could later be changed through another name takes no new
array. A `List<Int32[3]>` is not accepted as a `List<Int32[4]>` or as a
`List<Array<Int32>>`, and a function value may not ask for a length that its
declared type does not promise.

Comparing arrays of different lengths with `==` is allowed and is `false`. The
result of a slice, `map`, or `filter` is an array of any length. Fixed size does
not waive bounds checking. The members are those of the `Array<T>` table on the
[Arrays](01-arrays.md) page.

---

**Previous:** [← Arrays](01-arrays.md) · **Next:** [ Lists](03-lists.md)
