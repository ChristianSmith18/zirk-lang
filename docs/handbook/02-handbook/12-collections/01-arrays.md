# Arrays

An `Array<T>` stores a fixed number of ordered values of the same element type.
Its length never changes after construction. Elements can be replaced, but they
cannot be appended or removed.

## Construction

```zirk
inmut names: Array<String> = ["Ada", "Grace", "Linus"];

inmut explicit: Array<Int32> = Array(1, 2, 3, 4);

mut sized: String[8]; // canonical explicit-size form
mut also: Array<String>(8); // supported alternative
```

The literal `[...]` infers the fixed length. `T[n]` and `Array<T>(n)` allocate
`n` default-initialized elements, so both need an element type that
[has a default](02-fixed-arrays.md#elements-nobody-wrote). All forms produce a
fixed-size array.

Range elements expand before that length is fixed, preserving source order:

```zirk
inmut values: Array<Int32> = [9, 0 .. 3, 10];
inmut also: Array<Int32> = Array(0 .. 2);
// values is [9, 0, 1, 2, 10]; also is [0, 1]
```

## Indexing and replacement

```zirk
mut values: Int32[4] = [10, 20, 30, 40];

values[0]; // 10
values[1] = 25; // [10, 25, 30, 40]
values[-1]; // 40
values[10]; // raises IndexOutOfBoundsError
```

Bounds are checked in safe code. A negative index counts from the end. An index
outside the array raises `IndexOutOfBoundsError`, which `catch` can handle.

## Sharing and cloning

```zirk
inmut first: String[3] = ["a", "b", "c"];
inmut second = first;

second[0] = "X";

// first and second both contain ["X", "b", "c"]
```

Arrays are managed references. Assignment aliases the same array. To get
an independent array, use `clone()`, which copies the elements too:

```zirk
inmut independent = first.clone();
independent[0] = "Y";

// first is ["X", "b", "c"]
// independent is ["Y", "b", "c"]
```

## Slicing

A written bound outside the array raises `IndexOutOfBoundsError`, on a read and
on a slice assignment, and a written step of zero raises `InvalidStepError`.

A slice is a new array that holds the same elements. Replacing an element of the
slice does not change the source. An element that is a reference is the same
object in both:

```zirk
inmut numbers: Int32[5] = [1, 2, 3, 4, 5];
inmut middle = numbers[1: 4]; // [2, 3, 4]

middle[0] = 99;
// numbers is still [1, 2, 3, 4, 5]
```

Only an explicit read-only view shares the storage of a subregion. No mutable
view may weaken an `inmut::strict` source.

## Fixed size in the type

A declaration that makes the size part of the type communicates an additional
compile-time contract. It does not select a different resizable collection.

```zirk
fn checksum(bytes: UInt8[16]): UInt32 { ... }

inmut header: UInt8[16] = ...;
checksum(header);         // valid
checksum(some_array);     // filled or refused by its length, see below
```

A shorter array is copied into a new one of `n` elements, filled with the
default of `T`, with a warning where the lengths are known; a longer one is an
error. See [Fixed Arrays](02-fixed-arrays.md#taking-an-array-as-tn).

## Iteration

```zirk
for value in values {
    process(value);
}
```

Arrays implement `Iterable<T>`. Mutation during iteration is a controlled error.

## Equality

Array equality is element-wise when `T` is `Equatable`:

```zirk
inmut a: Int32[3] = [1, 2, 3];
inmut b: Int32[3] = [1, 2, 3];

a == b; // true
a is b; // false: two different array instances
```

## Transformations

`Array<T>` supports the same eager, chainable transformations as `List<T>`:

```zirk
inmut values: Int32[4] = [1, 2, 3, 4];

inmut doubled = values.map((n: Int32): Int32 => n * 2); // Array<Int32>
inmut evens = values.filter((n: Int32): Boolean => n.is_even()); // Array<Int32>
inmut sum = values.reduce(0, (acc: Int32, n: Int32): Int32 => acc + n); // Int32
```

`map` produces an array as long as its source, typed `Array<T>` like the result
of `filter`, whose length is determined at runtime. `reverse` mutates the
array in place. `take` and `skip` clamp to the length and raise
`InvalidArgumentError` for a negative count. Use `to_list()` when you need a
resizable collection.

The compiler lowers `Array.map` directly into one exactly-sized contiguous
allocation and indexed writes. It does not use a growable `List` buffer, so it
is the preferred representation when the cardinality is stable.

Sequence pipelines execute eagerly and preserve the array result family for
`map`/`filter`; `collect()` materializes the values as a `List<T>`.

`sum()` gives what a loop adding the elements with `+` in order gives: an
`ArithmeticOverflowError` as soon as a partial total does not fit the element
type. `.parallel.sum()`, and `sum()` after other `.parallel` steps, promise no
order, so they raise that error only when the total itself does not fit.
Floating-point sums follow the rules of floating-point `+`.

## When to choose an array

- Choose `Array<T>` or `T[n]` when the size is fixed and known.
- Choose `List<T>` when the size may grow or shrink.
- Choose fixed-size `T[n]` when the size is part of a protocol, native layout,
  or function contract.

## Relationship to fixed arrays

[Fixed Arrays](02-fixed-arrays.md) explains the same concept with emphasis on
explicit-size types and native interoperation. The distinction is style: use
`Array<T>` for general fixed collections and `T[n]` when the size is a visible
part of the contract.

## API

Fixed-length ordered storage. Elements can be replaced, never appended or
removed. A managed reference: assignment aliases, `clone()` separates.

### Properties

| Member | Type | Description | Status |
| --- | --- | --- | --- |
| `length` | `UInt64` | Fixed element count | implemented |
| `is_empty` | `Boolean` | `length == 0` | implemented |

### Methods

| Signature | Returns | Description | Status |
| --- | --- | --- | --- |
| `Array(e0, e1, …)` / `[e0, e1, …]` | `Array<T>` | Literal construction; infers fixed length | implemented |
| `Array(n)` | `Array<T>` | `n` default-initialized elements; `T` comes from the binding annotation | implemented |
| `a[i]` | `T` | Checked indexing | implemented — negative-from-end indices resolve as `length + index` |
| `a.get(i)` | `Result<T, IndexOutOfBoundsError>` (or `T?` in nullable value context) | Safe lookup; preserve or project absence | implemented |
| `a[i] = v` | `Void` | Checked element replacement | implemented |
| `a[start:end:step]` | `Array<T>` | Copying slice (safe code) | implemented |
| `a.fill(value)` | `Void` | Overwrite every element | implemented |
| `a.copy_from(source)` | `Void` | Equal-length bulk copy | implemented |
| `a[start:end:step] = source` | — | Equal-length slice replacement | implemented |
| `a.sort_unstable()` | `Void` | Sort without a stability guarantee | implemented |
| `a.contains(value)` | `Boolean` | Membership | implemented |
| `a.find(predicate)` | `T?` | First matching element | implemented |
| `a.position(predicate)` | `UInt64?` | Index of the first matching element | implemented |
| `a.any(predicate)` / `a.all(predicate)` | `Boolean` | Stop at the first deciding element | implemented |
| `a.zip(other)` | `Array<Tuple<T, U>>` | Pair elements, ending with the shorter input | implemented |
| `a.map(fn)` | `Array<U>` | Eager transform; result length matches source | implemented |
| `a.filter(fn)` | `Array<T>` | Eager selection; result length is dynamic | implemented |
| `a.for_each(fn)` | `Void` | Eager side-effecting traversal | implemented |
| `a.flat_map(fn)` | `Array<U>` | Map then flatten one level | implemented |
| `a.reduce(initial, fn)` | `U` | Left fold over elements | implemented |
| `a.sum()` / `a.count()` | numeric `T` / `Int32` | Numeric sum / element count | implemented |
| `a.take(n)` | `Array<T>` | First `n` elements | implemented |
| `a.skip(n)` | `Array<T>` | Elements after the first `n` | implemented |
| `a.reverse()` | `Void` | Reverse this array in place | implemented |
| `a.first()` / `a.last()` | `T?` | Read the first or last element | implemented |
| `a.sort()` / `a.sort_by(cmp)` | `Void` | Stable natural or comparator sort in place | implemented |
| `a.sort_with(comparator)` | `Void` | Stable sort by a negative, zero or positive result | implemented |
| `a.collect()` | `List<T>` | Materialize a sequence pipeline as a list | implemented |
| `a.to_list()` | `List<T>` | Materializes as a list | implemented |
| `a.to_set()` | `Set<T>` | Materializes as a set | implemented |
| `a.to_array()` | `Array<T>` | New array with the same elements | implemented |
| `a.to_map()` | `Map<K, V>` | From two-element tuples; a later key replaces the value | implemented |
| `a.iterator()` | `Iterator<T>` | Lazy single-pass iterator | implemented |
| `a.clone()` | `Array<T>` | New array with copies of the elements | implemented |
| `a.to_string()` | `String` | Rendering | implemented |

`fill`, `copy_from`, and slice replacement preserve exact length. Structural
mutation during iteration is a controlled error (`IteratorInvalidatedError`).

### Examples

```zirk
mut values: Int32[4] = [10, 20, 30, 40];
values[1] = 25;
values[-1]; // 40
mut middle = values[1:4]; // new array: [25, 30, 40]

// Eager chain on the array itself.
mut doubled = values.map((x: Int32): Int32 => x * 2); // Array<Int32>
mut evens = values.filter((x: Int32): Boolean => x.is_even()); // Array<Int32>, any length
mut sum = values.reduce(0, (acc: Int32, x: Int32): Int32 => acc + x); // Int32

mut copy = values.clone();
copy is values; // false
```

---

**Previous:** [← Collections](README.md) · **Next:** [ Fixed Arrays](02-fixed-arrays.md)
