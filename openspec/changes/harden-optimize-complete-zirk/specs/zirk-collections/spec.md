## MODIFIED Requirements

### Requirement: Collection families and alias boundary
Array and fixed `T[n]` SHALL be ordered fixed-size references, List an ordered dynamic reference, Map and Set insertion-ordered references, Deque an ordered double-ended sequence reference, PriorityQueue a priority-ordered reference with stable tie ordering, Queue a FIFO-restricted reference, Stack a LIFO-restricted reference, Range a lazy value, and Tuple a heterogeneous value. Whole reference assignment SHALL alias; extraction SHALL yield the stored value, copying a value type and sharing a reference. `String` map keys and set elements SHALL be stored and handed out as copies. Map and Set iteration SHALL preserve insertion order independently of their internal hash-table order.

A declared `T[n]` SHALL know its length: a different `n` is a different type, and `T[n]` SHALL be usable as `Array<T>` sharing the same object. Where a value meets a declared `T[n]`, an array of `n` elements SHALL be shared, a shorter one SHALL be copied into a new array of `n` elements holding the default of `T` in the rest, and a longer one SHALL be refused. A length known at compile time SHALL be diagnosed (a warning for a shorter array, an error for a longer one); a length known only at run time SHALL fill silently or throw a catchable `IndexOutOfBoundsError` naming both lengths. A shorter array of a type without a default SHALL be refused. An invariant position SHALL NOT convert between lengths. Only a value that is stored SHALL be converted: a value a collection is asked about SHALL be compared as it is.

#### Scenario: Shorter array into a fixed length
- **WHEN** `mut values: Int32[4] = [1, 2];` is checked and run
- **THEN** the compiler warns that the lengths differ and `values` holds `1, 2, 0, 0`

#### Scenario: Longer array of unknown length
- **WHEN** an `Array<Int32>` of four elements is passed to a parameter declared `Int32[3]`
- **THEN** `IndexOutOfBoundsError` is thrown naming both lengths

#### Scenario: Invariant position
- **WHEN** a `List<Int32[3]>` is passed where `List<Int32[4]>` is declared
- **THEN** compilation fails

#### Scenario: Elements nobody wrote
- **WHEN** `Array<T>(n)` or `T[n]` without a value names an element type with no default value
- **THEN** compilation fails, and where `T` has a default each element holds it, a `T[m]` element being a new array

#### Scenario: A question about another length
- **WHEN** a `List<Int32[2]>` is asked whether it contains an array of one element
- **THEN** the answer is `false` and nothing is filled or thrown

#### Scenario: List element extraction
- **WHEN** `mut first = users[0]` extracts a User and first is mutated
- **THEN** the stored users[0] observes the change

#### Scenario: Indexed place mutation
- **WHEN** `users[0].name = "Grace"` is assigned
- **THEN** the User stored in the list is mutated

#### Scenario: Map and Set preserve insertion order
- **WHEN** entries or elements are inserted into a map or set and then iterated
- **THEN** they are observed in insertion order regardless of hash seed or bucket layout

### Requirement: Python-style slice components with strict bounds
String, Array, and List slices SHALL accept `[start:end:step]` with omitted positive defaults `(0,length,1)` and omitted negative defaults `(last,before-first,negative step)`. End SHALL be exclusive, zero step and explicitly out-of-range bounds SHALL fail, and slices SHALL produce a new collection that holds the same elements. Tuple, Map, and Set SHALL not slice.

#### Scenario: Complete reverse slice
- **WHEN** `values[::-1]` is evaluated
- **THEN** it returns a new collection in reverse order

#### Scenario: Omitted ordinary step
- **WHEN** `values[n:w]` is evaluated
- **THEN** its step is one

### Requirement: Iteration, invalidation, views, and equality
Iteration SHALL use `Iteration<T>.Item/Done`, yield the stored elements, and make `Iterable<out T>` create a new iterator. Structural mutation SHALL invalidate existing iterators deterministically. Ordinary views SHALL be explicit read-only shared storage with bounded lifetime. Collection equality SHALL follow order for arrays/lists, mappings for Map, membership for Set, and range definition for Range.

#### Scenario: Structural invalidation
- **WHEN** a List grows after an iterator is created and that iterator advances
- **THEN** it produces IteratorInvalidatedError rather than observing stale storage

### Requirement: Collection clone and rendering

`Array<T>`, `List<T>`, and `Map<K, V>` SHALL expose `clone()` producing a new collection whose elements and map values are copies, made at any depth with one copy per source object. Map keys and set elements matched by identity SHALL stay shared, and `String` keys and elements SHALL be held by copy. Each element and map value type SHALL be `Clone`. A declared `clone()` returning its own class SHALL be called for every value of that class held by an element or map value, including inside tuples, enum payloads, unions, nullables and nested collections. A derived clone through a class SHALL require every subclass to be `Clone`. Cloning a collection of plain values SHALL remain one buffer copy. `Array<T>` and `List<T>` SHALL expose `to_string()` producing `[e0, e1, …]`. `Map<K, V>`, `Set<T>`, and `Range<T>` SHALL expose deterministic `{k: v, …}`, `{e, …}`, and literal-mirroring rendering. All collection types SHALL be valid in print/println and string interpolation.

#### Scenario: Clone separates

- **WHEN** `l.clone()` is taken and the clone, or an element of it, is mutated
- **THEN** the source list and its elements are unchanged

#### Scenario: Identity keys stay shared

- **WHEN** a map with class-instance keys is cloned
- **THEN** the same instances find the values in the clone

#### Scenario: Element is not Clone

- **WHEN** a collection whose element type is not `Clone` is cloned
- **THEN** the program is rejected

#### Scenario: Rendering

- **WHEN** `List(1, 2).to_string()` runs
- **THEN** the result is `[1, 2]`

#### Scenario: Map rendering
- **WHEN** `Map<Int32, String>` holds keys `2` and `1`
- **THEN** it renders `{1: a, 2: b}` in deterministic order

### Requirement: Tuple value product type

The language SHALL provide a `Tuple<A, B, ...>` value type constructed with `(a, b, ...)` and indexed only by a compile-time constant. Tuples SHALL copy as values, sharing the references they hold, and SHALL support destructuring and direct pattern matching.

#### Scenario: Tuple construction and indexing
- **WHEN** `inmut t: Tuple<Int32, String> = (42, "x");` is declared
- **THEN** `t[0]` is `Int32` and `t[1]` is `String`

#### Scenario: Tuple destructuring
- **WHEN** `inmut (n, s) = (42, "x");` is evaluated
- **THEN** `n` is `42` and `s` is `"x"`

#### Scenario: Tuple in match
- **WHEN** `match t { (0, _) => {} (n, s) => {} }` is evaluated
- **THEN** the matching branch is selected and binds `n` and `s`
