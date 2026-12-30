# `std.collections`

The standard collection family combines fixed storage, resizable sequences,
deterministic mappings and lazy iteration:

| Type | Role | Ordering |
| --- | --- | --- |
| `Array<T>` | fixed-length indexed storage | index order |
| `List<T>` | resizable indexed sequence | index order |
| `Map<K,V>` | unique key/value associations | insertion order |
| `Set<T>` | unique values | insertion order |
| `Deque<T>` | efficient operations at both ends | sequence order |
| `PriorityQueue<T>` | priority removal | priority then stable tie order |
| `Queue<T>` | FIFO-restricted deque API | insertion order |
| `Stack<T>` | LIFO-restricted sequence API | insertion order |
| `Range<T>` | finite arithmetic value sequence | range definition |

Specialized multimaps, multisets, trees and linked lists can be implemented as
packages. `Map`/`Set` remain deterministic without separate public hash/ordered
families. Hashing uses a per-process defensive seed while iteration preserves
insertion order.

> **Implementation status:** the sequence and keyed collection types below
> are available through the bundled `std.collections` source facade and retain
> their existing compiler-owned type identities and runtime operations. The
> explicit import is stable; unqualified built-in spellings remain compatible.
> The Zirk feature catalog records the stage and target evidence for each
> family.
> `Array<T>`, `List<T>` and `Range<T>` (`start..end`, `start..end:step`,
> inferred descending direction, slicing, expansion, and `Iterable<T>` for
> integer `T` and `Duration`)
> are delivered by `array-list-tuple-duration-regex`. `Map<K,V>` and `Set<T>`
> currently use layout-aware key, element and Map value storage for admitted
> scalar and reference types, including 128-bit integers and `Float128`; insertion-ordered
> operations, Set algebra, and typed `Map.keys()`, `Map.values()`,
> `Map.entries()` and Set iteration snapshots. Nullable layouts with a defined
> runtime representation (including text), heterogeneous tuples of
> byte-canonical fields, and payload enums with recursively eligible fields
> are also covered. `Deque<T>`, `PriorityQueue<T>`, `Queue<T>` and `Stack<T>`
> have constructors, typed operations, interpreter/native parity and focused
> GC coverage. Map/Set key and element support includes nested `String`/`Char`
> tuple snapshots, nullable `Decimal`, recursive enum payloads, direct union
> alternatives (including nullable and tuple-contained unions), and mutable
> reference identity, including enum payloads with `String`/`Char` fields.
> Intersections of class and contract references are covered. A composition with
> a part that has no canonical Hash/Equal, such as a callable, is
> rejected with a diagnostic that names that part. The 4096-byte
> inline union payload limit is a defined representation boundary; oversized alternatives must be
> rejected before backend emission.

> **Sequence availability:** `Array<T>`, `List<T>` and `Range<T>` have eager
> `map`, `filter`, `for_each`, `reduce`, `sum`, `count`, `collect`, `contains`,
> `flat_map`, `take`, `skip`, `any`, `all`, `find`, `position` and `zip`;
> arrays and lists also have nullable `first`/`last`, `reverse`, `sort`,
> `sort_by` and `sort_with` (`List<T>` also has `pop`). `Array`, `List`, `Set`,
> `Range`, `Deque`, `Queue` and `Stack` convert with `to_list`, `to_array` and
> `to_set`, and with `to_map` when the elements are two-element tuples.
> Iterators have the lazy adapters and terminals described below.

## Reference, mutation and copying

Whole collection assignment shares its reference. Projection reads—index,
iterator item, map entry or view element—yield the stored values, so references
are shared. `String` map keys and set elements are stored and handed out as
copies. A slice is a new collection that holds the same elements. A projection
used as a mutation place updates original storage. `clone()` on a collection
makes a new collection that holds the same elements; it does not copy them.

`inmut` prevents rebinding but does not freeze referenced contents;
`inmut::strict` deeply prevents mutation. Separate `ReadonlyList` families are
therefore unnecessary. Standard collections are not implicitly thread-safe;
shared mutation uses synchronization or channels.

## Access and mutation

Ordered collections accept negative indices and perform checked access. A
missing `Map` key read with `map[key]` raises `LookupError`; an invalid position
in an `Array` or a `List` stops the program. `get` returns `Result`, and nullable
value contexts project that same result to the value or null. Slices use
`[start:end:step]`, Python-style omitted defaults, strict explicit bounds and
equal-length replacement.

```zirk
import { Array, Deque, List, Map, PriorityQueue, Queue, Range, Set, Stack } from std.collections;
import { println } from std.io::stdout;
fn main(): Void {
    mut list: List<Int32> = List();
    list.add(1);
    list.insert(0, 2);
    inmut changed: Boolean = list.remove(2);

    mut map: Map<Int32, Int32> = Map();
    map.set(1, 7); // Void; replacement retains the key's position
    inmut found: Boolean = map.contains_key(1);
    inmut outcome: Result<Int32, LookupError> = map.get(1);
    inmut keys: Array<Int32> = map.keys(); // insertion-order snapshot
    inmut values: Array<Int32> = map.values(); // insertion-order snapshot
    inmut entries: Array<Tuple<Int32, Int32 >> = map.entries();

    mut set: Set<Int32> = Set();
    inmut inserted: Boolean = set.add(8);
    inmut present: Boolean = set.contains(8);
    inmut removed_from_set: Boolean = set.remove(8);

    mut deque: Deque<Int32> = Deque();
    deque.push_front(1);
    deque.push_back(2);
    inmut front: Result<Int32, EmptyCollectionError> = deque.front();
    inmut last: Result<Int32, EmptyCollectionError> = deque.pop_back();

    mut queue: Queue<Int32> = Queue();
    queue.enqueue(3);
    inmut next: Result<Int32, EmptyCollectionError> = queue.dequeue();
    inmut head: Result<Int32, EmptyCollectionError> = queue.peek();

    mut stack: Stack<Int32> = Stack();
    stack.push(4);
    inmut top: Result<Int32, EmptyCollectionError> = stack.pop();
    inmut peeked: Result<Int32, EmptyCollectionError> = stack.peek();

    mut priority: PriorityQueue<Int32> = PriorityQueue();
    priority.enqueue(6);
    priority.enqueue(5);
    inmut least: Result<Int32, EmptyCollectionError> = priority.peek();
    inmut removed_least: Result<Int32, EmptyCollectionError> = priority.dequeue();
    println((found && inserted && present && removed_from_set).to_string());
}
main();
```

`Array` never resizes; `fill`, `copy_from` and slice replacement preserve its
exact length. `List` grows automatically. Only `length` is public: allocation
capacity, reservation and shrinking remain runtime implementation details.
`clear()` is a logical operation and makes no observable capacity promise.

`copy_from(source)` and `values[start:end:step] = source` take an `Array` or a
`List` with the receiver's element type, and behave as if the source were copied
first. Unequal lengths raise `InvalidArgumentError` and leave the receiver
unchanged. `remove_at` and `splice` positions may count from the end; an invalid
position stops the program like any invalid index, before the list changes.

`Map.length` and `Set.length` have type `UInt64`. `Map.set` returns `Void`;
`Set.add` returns whether it inserted a new value. Updating a Map key preserves
its position, while removing and reinserting it appends it to the end.
Set's `for … in` loop visits elements in insertion order.

Map keys and Set elements require coherent `Hash` and `Equal`; equal values
must hash equally. Mutable class references use object identity. In the current
runtime, accepted keys/elements preserve their complete declared storage
layout. Map values preserve their declared byte layouts. Nullable values,
tuples, and payload enums derive equality when every participating field has a
canonical stored equality representation. Text keys/elements use normalized
content, and floating signed zero is normalized before hashing and comparison.
Nested tuple and active enum-variant fields use normalized content snapshots
for `String` and `Char`; nullable Decimal and the tested union key/element
layouts use recursive capabilities. An intersection of class and contract
references is matched by object identity, as each of its members is. A
composition with a part that has no canonical Hash/Equal is rejected, and the
diagnostic names that part. This applies to `Map`, `Set`, `to_set`, `to_map`
and `get_or_insert_with`. A key class that declares `_equals` with a
signature `==` could not call is rejected. Set union, intersection,
difference and symmetric difference preserve deterministic result order
without mutating their inputs.
Sets include union, intersection, difference, symmetric difference and subset,
superset/disjoint queries.

`Deque<T>` provides front/back pushes, pops and inspection, `clear()`,
`length: UInt64`, and `is_empty: Boolean`; empty pops and inspection return
`Result<T, EmptyCollectionError>`. `Queue<T>` exposes only FIFO `enqueue`,
`dequeue`, and `peek`; `Stack<T>` exposes only LIFO `push`, `pop`, and `peek`.
Both also provide `clear`, `length`, `is_empty`, and typed empty results.
`PriorityQueue<T>` accepts Boolean, Char, integer, Float16/32/64/128, Decimal,
and String values with a natural total order; it dequeues the least value and
preserves insertion order for ties. All four collection families invalidate
iterators after structural mutation. Growth failure raises catchable
`AllocationError` without partial mutation.

## Eager and lazy transformation

`List<T>` and `Array<T>` have eager, chainable `map`, `filter`, `flat_map`,
`reduce`, `take`, `skip`, and `reverse`. The result keeps the family of the
receiver, and a `Range` gives a `List`. `take` and `skip` clamp to the length
and raise `InvalidArgumentError` for a negative count. For example:

```zirk
inmut names: List<String> = users
.filter((user: User): Boolean => user.active)
.map((user: User): String => user.name);

inmut unique: Set<String> = users
.filter((user: User): Boolean => user.active)
.map((user: User): String => user.name)
.to_set();
```

This is the default idiom for in-memory collections: it is readable, the
intermediate collections are explicit, and the type of the final expression is
clear from the last method.

Every `Iterator<T>`, including a class that only implements `next()`, also has
lazy transformations. A method that the class declares wins over the adapter of
the same name. A collection gives such an iterator through `iterator()`:

```zirk
inmut names: List<String> = users
.iterator()
.filter((user: User): Boolean => user.active)
.map((user: User): String => user.name)
.collect();
```

Without an expected type, use `collect<List<String>>()`, `to_list`, `to_set` or
`to_map`. Materialization is never implicit because it consumes the iterator,
allocates and may fail.

## Iterator contract

`Iterable<T>` creates `Iterator<T>`; an iterator is single-pass and returns
`Iteration.Item(value)` or permanently `Iteration.Done`. `for ... in` accepts either
one: given an iterator, it advances that value itself, so a second loop over it
sees nothing, and a loop left with `break` leaves the rest to be consumed. Values are the stored
elements. Structural source mutation produces deterministic
`IteratorInvalidatedError` rather than stale reads. Read-only views share
storage for a checked lifetime and produce `ViewInvalidatedError` after a
structural change; mutable views are excluded initially.

The standard lazy catalog includes `map`, `filter`, `reduce`, `enumerate`,
`zip`, `zip_exact`, `chain`, `flatten`, `flat_map`, `take`, `skip`, predicate
variants, `chunks`, `chunks_exact`, `windows`, `windows_view`, `inspect`,
`partition`, `group_by`, `find`, `position`, `contains`, `any`, `all`,
`for_each`, `count`, `min`, `max`, `sum`, `first`, `last`, `nth` and `collect`.

`zip` ends with the shorter input. `zip_exact` consumes both inputs and returns
a `Result` with the `List` of pairs, or an error when their lengths differ.
`chunks` retains a final partial chunk; `chunks_exact` exposes its remainder.
`windows` copies independent lists, while `windows_view` explicitly borrows a
checked view. Empty `reduce` without an initial value returns
`Result.Error(EmptyIterationError)`.

Sorting is stable by default. `sort_by` extracts a key; `sort_with` accepts an
advanced comparator; `sort_unstable` explicitly trades stability for an
implementation advantage. Sorting works on a copy and writes the
collection once the order is complete: a comparator that raises or is cancelled
leaves it as it was, and changes a comparator makes to it are replaced by the
sorted elements, up to the length it has then. `Range` always has a finite end—there is no
`Range.from(0)`—and equality compares its definition.

Pure CPU iteration does not suspend or check cancellation magically. Use an
explicit check or the delivered `.parallel` collection adapter. Task-aware
streams remain separate from `Iterator` so iteration never hides suspension. Generator cleanup runs when
iteration finishes early, fails or is cancelled.

## Complexity

Array/List indexing is constant-time; List end-add is amortized constant-time;
middle insertion/removal is linear. Map/Set lookup is expected constant-time
with collision defenses. Stable comparison sorting is `O(n log n)`. Lazy
iterator adapters use constant adapter storage unless their documented
operation (such as sorting/grouping) must buffer. Allocation/size limits return
typed failures rather than silently dropping values.

Executable evidence: [native/interpreter collection parity](../../../crates/zirk-cli/tests/object_engine_parity.rs), [semantic admission and rejection checks](../../../crates/zirk-sema/tests/typing.rs), and [forced-GC end-to-end cases](../../../crates/zirk-cli/tests/end_to_end.rs).

---

**Previous:** [← std.text](05a-std-text.md) · **Next:** [ std.time](07-std-time.md)

## Equality

`==` and `!=` compare what two collections hold: arrays, lists, deques, queues
and stacks element by element in order, sets by membership, maps by key and
value, and ranges by start, end, step and inclusivity. Both sides have the same
type, and the elements need equality: a class element declares
`_equals(other: C): Boolean` (inside a tuple, a class without it compares by
identity). A priority queue is not comparable. If `_equals` changes the size of
either operand while they are being compared, they are different.

## Read-only views

`list.view(start, end)` and `array.view(start, end)` read the positions from
`start` up to `end` in place, and `windows_view(size)` yields one such view per
window. `Deque` also has `windows_view`; `Queue` and `Stack` expose only their
own end operations and iteration, so they have neither. A view offers `length`, `is_empty`, `get(index)`, `to_list()` and
`iterator()`, so it can be passed as an `Iterable<T>`. It has no member that
writes. `get(index)` of a view returns the element itself and raises
`InvalidArgumentError` for a position outside the view. `length` is fixed when the view is created. Reading a view after the
list it reads was added to or removed from raises `ViewInvalidatedError`;
replacing an element does not.

A `for` over a `List`, `Map`, `Set`, `Deque`, `Queue` or `Stack` raises
`IteratorInvalidatedError` when the loop body adds or removes elements, as an
explicit iterator does.

## Order

`sort`, `sort_unstable`, `min`, `max` and `PriorityQueue` use one natural order
for `Boolean`, `Char`, `String` and the numeric types. `Char` and `String`
order by code point; this does not make `<` available between them.

## Range limits

A range is exact up to the last value of its element type, which may be any
integer of up to 64 bits or `Duration`. A loop over a range that reaches that
value ends there. 128-bit integers can be iterated from a range literal, but
cannot be kept in a `Range<T>` value. Creating a `Range<UInt64>` value with a
written step of 2^63 or more raises `InvalidStepError`; a `for` over the range
literal takes any step.

## Passing a collection to a function

A view and a class that implements `Iterable<T>` can be passed where an
`Iterable<T>` is expected. An `Array`, `List`, `Range` or other built-in
collection is not yet accepted there, although `for … in` walks it. Name the
collection type in the parameter, or pass `values.view(0, values.length as Int32)`
for an `Array` or a `List`.

## Covariant iteration

`Iterable<T>` and `Iterator<T>` only give elements out, so an implementation
for a class is accepted where one for its base class is expected: a class that
implements `Iterable<Dog>` can be passed as `Iterable<Animal>`. The opposite
direction, and element types that are not classes, are rejected.
