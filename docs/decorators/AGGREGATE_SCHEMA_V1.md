# Repeatable wrapper aggregate schema v1

The aggregate schema is a recursive, immutable value tree. It permits strings,
booleans, width-tagged integers, width-tagged finite floats, decimals, null,
ordered lists, maps, positional tuples, and typed records. Runtime handles,
closures, resources, capabilities, `undefined`, `void`, and `never` are not
portable values.

The canonical byte stream begins with the ASCII bytes
`zirk-decorator-aggregate\0v1`. Each value then uses a one-byte tag followed
by its payload:

| Tag | Value | Payload |
| --- | --- | --- |
| `01` | String | u64 big-endian byte length, UTF-8 bytes |
| `02` | Boolean | `00` or `01` |
| `03` | Integer | length-prefixed width name, length-prefixed base-10 value |
| `04` | Float | length-prefixed width name, length-prefixed 32-digit lowercase hexadecimal bit pattern |
| `05` | Decimal | length-prefixed canonical text |
| `06` | Null | no payload |
| `07` | List | u64 big-endian item count, recursively encoded items in list order |
| `08` | Map | u64 count, recursively encoded key/value byte strings sorted by key bytes, then value bytes |
| `09` | Tuple | u64 item count, recursively encoded items in declaration order |
| `0a` | Typed record | length-prefixed type name, u64 field count, fields sorted by UTF-8 field name, then each name and value |
| `0b` | Char | length-prefixed UTF-8 grapheme |
| `0c` | Duration | signed 64-bit big-endian nanosecond count |

Every length-prefixed byte string uses an unsigned 64-bit big-endian length.
Map keys are unique by canonical key bytes. Typed record field names must be
unique. Nominal compiler layout IDs, source paths, spans, and checkout roots
are excluded. The cache fingerprint is lowercase SHA-256 of the complete byte
stream, including the schema prefix.

The encoder and deterministic-ordering tests live in
`crates/zirk-decorators/src/cache.rs`. Runtime argument evaluation is
implemented for scalar values, lists, maps, tuples, and immutable object
records. A map literal is written as `Map((key, value), ...)`; entries are
inserted and canonically ordered by their encoded key. Bounded `const fn`
helpers may construct typed lists, maps, and immutable object records. Empty
lists and maps are accepted from typed `const fn` returns. Empty map
construction remains available as `Map()` in ordinary typed runtime code. A
direct map constructor argument must contain at least one pair so its key and
value types are unambiguous.

## Wrapper argument limits

The current wrapper materializer accepts a maximum aggregate depth of 16,
4,096 aggregate child values, and 262,144 bytes in this schema's canonical
encoding. Constant evaluation uses the semantic constant evaluator's
deterministic 100,000-unit fuel ceiling and links budget failures to the
decorator application. Each limit is checked before the wrapper layer is
staged. Pure `const fn` helpers may construct typed lists, maps, and immutable
object records.
