# String

`String` is Zirk's native mutable Unicode reference. Its public sequence is made
of graphemes (`Char` values), while bytes, code points, caching and allocation
remain runtime details unless explicitly requested.

```zirk
mut language = "Zirk";
inmut greeting = "Hello, {language}";
```

`length` counts graphemes. Interpolation evaluates expressions through their
formatting contracts; it is not raw source substitution.

## Reference identity and cloning

Assignment shares an instance:

```zirk
mut first = "hello";
mut second = first;
second[0] = 'H';

first == "Hello"; // true: content equality
first is second; // true: same reference
```

`clone()` makes independent logical content:

```zirk
mut copy = first.clone();
copy[0] = 'Y';
first == "Hello";
copy == "Yello";
first is copy; // false
```

## Binding permissions

`mut` permits reassignment and content mutation. `inmut` fixes the binding but
still permits element/slice mutation. `inmut::strict` prohibits both and cannot
yield a mutable alias or be acquired while one remains accessible.

```zirk
inmut fixed = "hello";
fixed[0] = 'H'; // valid
fixed = "bye"; // error

inmut::strict frozen = "hello";
frozen[0] = 'H'; // error
mut safe = frozen.clone(); // valid independent copy
```

## Indexing and slicing

Positive indices count from the start; negative indices count from the end.
Every bound is checked—Zirk never clamps an invalid index silently. An index or
a written slice bound outside the text raises `IndexOutOfBoundsError`.

```zirk
text[0]
text[-1]
text[start: end: step]
text[: end]
text[start:]
text[::- 1]
```

Individual assignment requires one `Char`. Slice assignment requires exactly
the same number of graphemes on both sides, preserving sequence length:

```zirk
mut text = "hola";
text[0] = 'H'; // valid
text[0:2] = "ca"; // valid
text[1:3] = "i"; // slice length mismatch
text[0] = "Hello"; // expected Char
```

> **Implementation status:** replacing a slice of a `String` is not available
> yet. Build a new String: `text = "ca" + text[2:];`.

An indexed write modifies the String itself, so every alias of it sees the
change. `clone()` gives independent content, and a `mut` String cannot be bound
as an `inmut::strict` alias, or the reverse.

## Concatenation and conversion

Only two Strings concatenate directly:

```zirk
"value=" + "42"; // valid
"value=" + 42; // type error
```

Convert the individual value explicitly with `String(42)`/`to_string()`, or use
interpolation:

```zirk
"value=" + String(42); // "value=42"
"value={42}"; // "value=42"
```

`String(expression)` evaluates the complete expression first and converts only
its final result. It does not make `String("value=" + 42)` valid.

## Universal text rendering

Every value-producing type has `to_string(): String`. `print`, `println`, and
`"{expression}"` use that same conversion; only `Void` and `Never` are
rejected because they produce no value. Nullable values render their inner
value when present and `<Null>` when absent.

Collections render recursively (`[a, b]`, `{key: value}`, `{element}`), ranges
mirror their literal (`1..=10:2`), regexes render as `re'pattern'`, opaque
handles use `<TypeName>`, and a callable uses `<Function name>` or
`<Function>`. Structural object values and payload enum variants render their
fields. A class renders only its `public` fields, inherited ones included:
`private` and `protected` fields are left out, so a class with none to show
renders as `A()`. A declared `to_string()` can show whatever it chooses.
Local-class compiler suffixes and synthetic inner-class `outer` fields never
appear. The former `record` declaration form was removed.

A class value that is already being printed around the current one renders as
`<cycle>`. The same object twice side by side is printed twice.

An `Object` renders its properties in the order they were added, as
`{key: value, key: value}`, and a `Dynamic` value renders as the value it
holds. Today a class instance held in either one renders as `<object>`, without
calling its `to_string()`.

## Repetition

`String * Integer` and `Integer * String` return a new repeated String:

```zirk
"ja" * 3; // "jajaja"
3 * "ja"; // "jajaja"
"ja" * 0; // ""
```

The count must be a non-negative integer. Negative/non-integer counts and a
result too large to represent or allocate are controlled errors. `*=` stores a
new result and therefore requires a `mut` binding.

## Ordering and API

Operators use deterministic locale-independent Unicode ordering. Human
linguistic sorting uses an explicit locale-aware collation API.

The native API includes `length`, `byte_length`, `is_empty()`, `contains()`,
`starts_with()`, `ends_with()`, `find()`, `replace()`, `trim()`,
`trim_start()`, `trim_end()`, `to_lowercase()`, `to_uppercase()`, `split()`,
`lines()`, `substring()`, `normalize()`, `bytes()`, `codepoints()`, `chars()`,
`clone()` and `to_string()`. Transforming methods return a String/value or view
as documented; mutation occurs only through explicit assignment/mutating APIs.

## API

`String` is the native mutable grapheme-indexed reference. `length` counts
graphemes; `byte_length` counts encoded bytes.

### Properties

| Member | Type | Description | Status |
| --- | --- | --- | --- |
| `length` | `Int32` | Grapheme count | implemented |
| `byte_length` | `Int32` | Encoded byte count | implemented |

### Methods

| Signature | Returns | Description | Status |
| --- | --- | --- | --- |
| `text.is_empty()` | `Boolean` | `length == 0` | implemented |
| `text.contains(needle)` | `Boolean` | Substring test | implemented |
| `text.starts_with(prefix)` | `Boolean` | Prefix test | implemented |
| `text.ends_with(suffix)` | `Boolean` | Suffix test | implemented |
| `text.search(needle)` | `Int64` | First grapheme index of `needle`, or `-1` | implemented |
| `text.find(needle)` | `Int64?` | First grapheme index of `needle`, or `null` | implemented |
| `text.replace(needle, replacement)` | `String` | New string with all occurrences replaced | implemented |
| `text.trim()` | `String` | Removes Unicode whitespace at both ends | implemented |
| `text.trim_start()` / `text.trim_end()` | `String` | One-sided trims | implemented |
| `text.to_lowercase()` | `String` | Unicode-aware lowercase | implemented |
| `text.to_uppercase()` | `String` | Unicode-aware uppercase | implemented |
| `text.split(separator)` | `List<String>` | Split on `separator`; an empty separator yields graphemes | implemented — `remove_empty:` remains specified |
| `text.split_whitespace()` | `List<String>` | Unicode-whitespace split | implemented |
| `text.lines()` | `List<String>` | Line terminators removed; meaningful empty lines kept | implemented |
| `text.substring(start, end)` | `String` | Grapheme-range copy; bounds checked | implemented — `end` is required today; the `end?` form is specified |
| `text.normalize(form)` | `String` | `form: UnicodeNormalization` | implemented |
| `text.bytes()` | `List<UInt8>` | Byte view | implemented |
| `text.codepoints()` | `List<UInt32>` | Scalar view | implemented |
| `text.chars()` | `List<Char>` | Grapheme view | implemented |
| `text.clone()` | `String` | Independent logical copy | implemented |
| `text.to_string()` | `String` | Identity | implemented |
| `String(value)` | `String` | Explicit conversion of one completed printable result; nested concatenation must already be valid | implemented |

> Indexing `text[i]` yields `Char`; slicing `text[start:end:step]` copies.
> Every bound is checked — Zirk never clamps silently. Negative indices
> counting from the end are implemented. Slice assignment requires equal grapheme counts on both
> sides.

### Examples

```zirk
mut text = "hola";
text[0] = 'H';                  // "Hola"
text.contains("ol");            // true
text.substring(0, 2);           // "Ho"
"ja" * 3;                       // "jajaja"
println("len={"πa".length}");  // graphemes, not bytes
```

---

**Previous:** [← Char](08-char.md) · **Next:** [ Void, Never, Null, and Object](10-void-never-null-object.md)
