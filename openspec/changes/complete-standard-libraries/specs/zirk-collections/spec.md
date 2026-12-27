## ADDED Requirements

### Requirement: Eager sequence operations cover the documented catalog

`Array<T>`, `List<T>`, and `Range<T>` SHALL provide eager `flat_map`, `take`, `skip`, `any`, `all`, `find`, `position`, and `zip`. Operations that return a sequence SHALL keep the `Array` or `List` family of their receiver, and `Range` SHALL return `List`. `find` and `position` SHALL return a nullable result. `zip` SHALL yield tuples and end with the shorter input. `take` and `skip` SHALL clamp to the length, and a negative count SHALL raise `InvalidArgumentError`. `any`, `all`, `find`, and `position` SHALL stop at the first deciding element. None of them SHALL mutate its receiver.

#### Scenario: Flattening keeps the family
- **WHEN** a program calls `[1, 2].flat_map((n) => [n, n * 10])` on an array
- **THEN** the result is the array `1, 10, 2, 20`

#### Scenario: Counts beyond the length
- **WHEN** `take(10)` and `skip(10)` are called on a list of three elements
- **THEN** they return the three elements and an empty list

#### Scenario: Short circuit
- **WHEN** `any` finds a match in the second of five elements
- **THEN** the callback has run exactly twice

### Requirement: Sorting accepts a comparator

`sort_with` SHALL sort an `Array` or `List` in place and stably, using a callback that returns a negative, zero, or positive integer. An exception thrown by the callback SHALL propagate and leave a permutation of the original elements.

#### Scenario: Equal elements keep their order
- **WHEN** records with equal keys are sorted with a comparator that returns zero for them
- **THEN** their original relative order is preserved

#### Scenario: Comparator throws
- **WHEN** the comparator throws while a list is sorted
- **THEN** the caller can catch the exception and the list still holds every original element once

### Requirement: Collections convert explicitly between families

`Array`, `List`, `Set`, `Range`, `Deque`, `Queue`, `Stack`, and iterators SHALL provide `to_list`, `to_array`, and `to_set`, in iteration order. Sequences and iterators of two-element tuples SHALL provide `to_map`, where a later equal key replaces the value and keeps the first position. A conversion to a keyed family SHALL require an admitted key type. The result SHALL be independent of its source.

#### Scenario: List to set
- **WHEN** a list `3, 1, 3` is converted with `to_set()`
- **THEN** the set iterates `3, 1`

#### Scenario: Pairs to map
- **WHEN** a list of tuples with a repeated key is converted with `to_map()`
- **THEN** the map holds the last value at the position of the first occurrence

### Requirement: Iterators provide the lazy adapter catalog

Every value that implements `Iterator<T>` SHALL provide the lazy adapters `map`, `filter`, `enumerate`, `zip`, `chain`, `flatten`, `flat_map`, `take`, `skip`, `take_while`, `skip_while`, `chunks`, `chunks_exact`, `windows`, and `inspect`, and the terminals `zip_exact`, `reduce`, `partition`, `group_by`, `find`, `position`, `contains`, `any`, `all`, `for_each`, `count`, `min`, `max`, `sum`, `first`, `last`, `nth`, `collect`, `to_list`, `to_array`, `to_set`, and `to_map`. An adapter SHALL NOT advance its source until it is advanced, SHALL be single-pass, and SHALL remain `Done` after completion. `chunks` SHALL keep a final partial chunk and `chunks_exact` SHALL expose its remainder. `reduce` without an initial value over an empty source SHALL return `Error(EmptyIterationError)`, and `zip_exact` SHALL report unequal length as a typed error. A method declared by the implementing type SHALL take precedence over an adapter with the same name. Standard collections SHALL create such an iterator through `iterator()`.

#### Scenario: Work is deferred
- **WHEN** `list.iterator().map(f).take(2)` is created and only its first element is requested
- **THEN** `f` has run exactly once

#### Scenario: User iterator
- **WHEN** a program class implements only `next()` and calls `filter(...).to_list()`
- **THEN** the adapters work on it

#### Scenario: Source changes
- **WHEN** a list grows after `list.iterator().map(f)` was created and the pipeline advances
- **THEN** it raises `IteratorInvalidatedError`

#### Scenario: Declared method wins
- **WHEN** a class that implements `Iterator<T>` declares its own `count()`
- **THEN** a call to `count()` runs the declared method

### Requirement: Arrays and lists provide the remaining structural operations

`Array` and `List` SHALL provide `fill`, `copy_from`, equal-length slice replacement, and `sort_unstable`. `List` SHALL provide `remove_at`, `splice`, and `clear`. `copy_from` and slice replacement SHALL raise a catchable error for unequal lengths and SHALL behave as if the source were copied first. An operation that fails its checks SHALL leave the receiver unchanged. `remove_at`, `splice`, and `clear` SHALL invalidate live iterators when they change the structure.

#### Scenario: Splice changes the length
- **WHEN** `splice(1, 2, [9])` is called on the list `1, 2, 3, 4`
- **THEN** the list holds `1, 9, 4`

#### Scenario: Unequal copy
- **WHEN** `copy_from` receives a source of another length
- **THEN** it raises an error and the receiver is unchanged

#### Scenario: Overlapping slices
- **WHEN** a slice of a list replaces an overlapping slice of the same list
- **THEN** the written values are those held before the operation

### Requirement: Ranges expose their definition

`Range<T>` SHALL provide `start`, `end`, `is_inclusive`, `is_empty`, `contains`, and `to_string`. `contains` SHALL be true exactly for values the range yields, SHALL take constant time, and SHALL be correct at the limits of `T`.

#### Scenario: Stepped range
- **WHEN** `0..10:3` tests `6` and `7`
- **THEN** the results are true and false

### Requirement: Collections compare by content

`==` SHALL compare arrays, lists, deques, queues, and stacks by ordered elements, maps by mappings, sets by membership, and ranges by definition, when the element types have equality. Comparing elements without equality SHALL be a compile-time error. Comparison SHALL NOT mutate either operand.

#### Scenario: Sets in another order
- **WHEN** two sets hold the same values inserted in different order
- **THEN** they are equal

### Requirement: Read-only views share storage safely

`Array` and `List` SHALL provide a read-only view of a range, and sequences SHALL provide `windows_view`. A view SHALL read the source's current elements without copying the sequence, SHALL offer no mutation, SHALL keep its source alive, and SHALL raise `ViewInvalidatedError` when used after a structural change of the source.

#### Scenario: Element replaced
- **WHEN** an element inside a view is replaced through the source
- **THEN** the view reads the new value

#### Scenario: Source grows
- **WHEN** the source list grows and the view is read
- **THEN** it raises `ViewInvalidatedError`

### Requirement: Iteration contracts are covariant

`Iterable<out T>` and `Iterator<out T>` SHALL accept an implementation for a subtype of `T` and SHALL reject the opposite direction at compile time.

#### Scenario: Subtype elements
- **WHEN** an `Iterable<Dog>` is passed where `Iterable<Animal>` is expected
- **THEN** the program compiles, and the reverse is rejected
