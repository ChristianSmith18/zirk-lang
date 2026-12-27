# Maps

`Map<K, V>` associates unique keys with values. Admitted keys and values are
stored using their complete declared byte layout, including 128-bit integers
and `Float128`; managed references inside supported entries are traced by the
collector. `String`
and `Char` keys are stored as normalized text snapshots, so mutating the source
string after insertion does not change the stored key.

```zirk
mut users: Map<UserId, User> = Map();
users.set(user.id, user);
```

Key types must satisfy the map's equality and hashing contract.
Lookup absence is reported by `get(key): Result<V, LookupError>`. Nullable
value contexts project that result to `V?`; callers that need diagnostics can
match the Result directly.

The current Map preserves insertion order. Updating an existing key keeps its
position; removing and reinserting it places it at the end. Iterating a map
directly yields `Tuple<K, V>` entries in that order. `keys()`, `values()` and
`entries()` return typed insertion-order snapshots.

`K` must meet the map's coherent equality/hash contract. `V` has no blanket capability requirement. Assignment aliases the map; `clone()` creates an independent map according to key/value clone contracts. Insert, update, and removal are referent mutations and are unavailable through strict aliases.

## API

Unique key/value associations; insertion-order iteration; `K` requires coherent
`Hash` + `Equal`.

> The runtime supports typed key and value storage for all integer widths,
> binary floats, Decimal, Boolean, text, Duration, Date, Time, DateTime,
> reference keys, and nullable keys with a defined runtime layout.
> Heterogeneous tuples, payload enums, unions, and intersections of class and
> contract references are matched by the values they hold, including text. A
> composition with a part that has no canonical equality and hashing, such as a
> callable or a record, is rejected with a diagnostic that names that part.
> A record is not a key even inside a tuple, enum, union or nullable: it can be
> changed through another alias, also when the declared type shows only
> immutable properties. Use a tuple of the values that identify it.
> Values may also be collections, ranges, callables, temporal values, `Regex`,
> `Channel`, `Mutex`, and `Weak`. For collections other than `List`, `Set`, and
> `Map`, and for the other kinds just listed, read an entry with `m[k]` or match
> the `Result` of `get`: it has no nullable `V?` form yet. Eager transformations
> are still pending.

### Properties

| Member | Type | Description | Status |
| --- | --- | --- | --- |
| `length` | `UInt64` | Entry count | implemented |
| `is_empty` | `Boolean` | Whether the map is empty | implemented |

### Methods

| Signature | Returns | Description | Status |
| --- | --- | --- | --- |
| `Map()` | `Map<K,V>` | Empty map construction | implemented |
| `Map<K,V>(entries)` | `Map<K,V>` | Construction from entries | implemented |
| `m[key]` | `V` | Checked lookup; absence is a typed error | implemented |
| `m.get(key)` | `Result<V, LookupError>` (or `V?` in nullable value context) | Safe lookup; preserve or project absence | implemented |
| `m.set(key, value)` | `Void` | Inserts or replaces; replacement retains insertion position | implemented |
| `m.remove(key)` | `Boolean` | Removes the key if present | implemented |
| `m.get_or_insert_with(key, factory)` | `V` | Stored value, or the factory's result, inserted | implemented |
| `m.contains_key(key)` | `Boolean` | Membership | implemented |
| `m.filter(fn)` | `Map<K,V>` | Eager selection over entries `(k, v) -> Bool` | implemented |
| `m.map_values(fn)` | `Map<K,U>` | Eager value transform `(k, v) -> U` | implemented |
| `m.keys()` | `Array<K>` | Insertion-order snapshot | implemented |
| `m.values()` | `Array<V>` | Insertion-order snapshot | implemented |
| `m.entries()` | `Array<(K, V)>` | Insertion-order snapshot | implemented |
| `m.to_list()` | `List<Tuple(K, V)>` | Materializes all entries | implemented |
| `m.to_array()` | `Array<Tuple(K, V)>` | Materializes all entries | implemented |
| `m.clear()` | `Void` | Logical emptying | implemented |
| `m.clone()` | `Map<K,V>` | Independent map per key/value clone contracts | implemented |
| `m.to_string()` | `String` | Rendering, with entries sorted by key | implemented |

### Examples

```zirk
mut users: Map<UserId, User> = Map();
users.set(user.id, user); // Void
match users.get(id) {
    Error(_) => stdout.println("absent"),
    Ok(user) => stdout.println(user.name),
}

mut labels: Map<String, Int32> = Map();
mut key: String = "café";
labels.set(key, 1); // the collection stores a normalized key snapshot
key[0] = "C"; // this mutation does not move the stored key
```

---

**Previous:** [← Lists](03-lists.md) · **Next:** [ Sets](05-sets.md)
