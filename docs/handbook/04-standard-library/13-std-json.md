# `std.json`

`std.json` converts strict JSON text to ordinary Zirk values and serializes
JSON-compatible Zirk values. It does not expose a second JSON object tree:
objects are `Object`, arrays are `List<Dynamic>`, and scalar values remain
ordinary Zirk values. A tagged internal number preserves the exact JSON number
text until a checked numeric conversion is requested.

## Parse and stringify

```zirk
import { JSON } from std.json;
import { println } from std.io::stdout;

try {
    inmut value: Dynamic = JSON.parse("\{\"name\":\"Ada\",\"active\":true\}");
    inmut json: String = JSON.stringify(value);
    inmut pretty: String = JSON.stringify_pretty(value);
} catch JsonConversionError(error) {
    println(error.message());
}
```

`JSON.parse(document)` returns `Dynamic`. Object properties can be read through
`Object` and narrowed with a checked cast. Arrays contain dynamic values. JSON
`null` becomes Zirk `null`. The parser rejects malformed JSON, duplicate keys,
documents larger than 16 MiB, and nesting deeper than 128 levels.

Call `JSON.parse_with_limits(document, limits)` to choose limits for a parse.
`JSONLimits.defaults()` preserves the standard 16 MiB document and depth-128
defaults; callers can also set string bytes, per-container item count, and
numeric token bytes. Values above the runtime hard ceilings fail with a
catchable `JsonConversionError` before the parsed value is materialized.

| Limit | Default | Most you can choose |
| --- | --- | --- |
| Document bytes | 16 MiB | 1 GiB |
| Nesting depth | 128 | 512 |
| Bytes of one string | 16 MiB | 16 MiB |
| Items of one container | 1,000,000 | 50,000,000 |
| Bytes of one number | 4,096 | 4,096 |

Without limits of your own, a document may also hold at most 100,000 values in
all. When you pass `JSONLimits`, that count is bounded only by the size of the
document you allow. This holds for parsing, `JSON.stringify_with_limits`, and
the stream reader and writer.

Compiled programs accept a selected depth of up to 512. The interpreter, which
also runs programs in the browser, refuses documents nested deeper than 128
even when the caller selects a higher limit, with the same
`JsonConversionError`.

For example:

```zirk
import { JSON, JSONLimits } from std.json;
import { println } from std.io::stdout;

fn main(): Void throws JsonConversionError {
    inmut limits: JSONLimits = JSONLimits(1048576, 64, 65536, 10000, 1024);
    inmut document: String = "\{\"status\":\"ok\"\}";
    inmut value: Dynamic = JSON.parse_with_limits(document, limits);
}
try { main(); } catch JsonConversionError(error) { println(error.message()); }
```

`JSON.stringify(value)` accepts JSON-compatible dynamic values, ordinary
objects, lists, and scalar values. It preserves parsed number tokens, emits
Unicode directly when permitted by JSON, and rejects duplicate keys at parse
time, cycles, callables, resources, and other values that JSON cannot
represent. Failures throw a catchable `JsonConversionError`; serialization
never returns partial output.
Of a class instance only the `public` fields are written, inherited ones
included: an object with none is `{}`. Among those fields, `Decimal`, `Array<T>`, `List<T>` and
`Dynamic` values are written like the values they hold; a union, `Map`, `Set`,
tuple or payload enum field is an error.
`JSON.stringify_pretty(value)` writes the same value model with deterministic
two-space indentation. It uses the shared default serialization limits, and
fails with `JsonConversionError` if the value is unsupported, cyclic, or
exceeds a limit. `JSON.stringify_with_limits` remains the compact form with
caller-selected limits, including the output-byte ceiling.

`JSON.canonicalize(value)` emits RFC 8785 JSON Canonicalization Scheme output:
object keys are sorted by UTF-16 code units, strings are not Unicode-normalized,
and number output follows the JCS binary64 profile. It throws
`JsonConversionError` when a value is unsupported or an exact parsed number
would change when represented in the JCS/I-JSON domain. For example,
`9007199254740993` is rejected instead of being rounded to a neighboring
binary64 value. Canonicalization also follows the shared default JSON limits.

## JSON Pointer and JSONPath

`JSON.pointer(value, pointer)` applies an RFC 6901 string pointer to an
ordinary JSON-compatible `Dynamic` value and returns the selected value as
`Dynamic`:

```zirk
inmut document: Dynamic = JSON.parse("\{\"users\":[\{\"name\":\"Ada\"\}]\}");
inmut name: Dynamic = JSON.pointer(document, "/users/0/name");
```

The empty pointer selects the root. Object names use exact Unicode string
comparison, `~1` decodes to `/`, and `~0` decodes to `~`. Array indexes use
canonical non-negative decimal notation. Invalid pointers and paths that do
not select a value throw a catchable `JsonConversionError`.

`JSON.query(value, expression)` evaluates an RFC 9535 JSONPath expression and
returns selected values as `List<Dynamic>`. A valid query with no matches
returns an empty list. Invalid syntax, unsupported functions, or query and
result-budget exhaustion throw `JsonConversionError`.

## JSON Schema

`JSON.validate(value, schema)` validates a JSON-compatible value against JSON
Schema Draft 2020-12 Core and Validation and returns a list of issues. Schemas
without `$schema` use Draft 2020-12. Local references and bundled 2020-12
meta-schemas resolve without network access. External resources must be supplied
explicitly with `JSON.validate_with_resolver(value, schema, resources)`; the
runtime never fetches remote references implicitly. Issues include RFC 6901
instance pointers, and shared document limits apply to the schema, instance,
and supplied resources.

## JSON5

`JSON.parse5(document)` parses the separate JSON5 grammar, including comments,
unquoted identifier keys, single-quoted strings, trailing commas, and JSON5
number forms. Results use the same ordinary `Dynamic`, `Object`, and
`List<Dynamic>` representation as strict JSON. JSON5's last-value-wins rule
applies to duplicate object keys. `JSON.parse` remains strict JSON.

Object literals use Zirk's regular object syntax and can be sent directly:

```zirk
import { JSON } from std.json;
import { println } from std.io::stdout;

fn main(): Void throws JsonConversionError {
    inmut name = "Ada";
    inmut body: Object = {
        status: "ok",
        "{name}": true
    };
    inmut encoded: String = JSON.stringify(body);
    println(encoded);
}
try { main(); } catch JsonConversionError(error) { println(error.message()); }
```

Identifier keys become literal strings. Quoted interpolated keys use normal
string interpolation and conversion. Computed access uses a string expression,
for example `body[key]`. JSON serialization is separate from ordinary object
rendering.

## Signatures

| Member | Result |
| --- | --- |
| `JSON.pointer(value, pointer: String)` | `Dynamic` |
| `JSON.has_pointer(value, pointer: String)` | `Boolean`, without throwing for a missing value |
| `JSON.query(value, expression: String)` | `List<Dynamic>` |
| `JSON.validate(value, schema: String)` | `List<Dynamic>` of issues; empty when valid |
| `JSON.validate_with_resolver(value, schema: String, resources)` | the same; `resources` is an object mapping each identifier to its schema |
| `JSONStreamReader.create(limits)` | `JSONStreamReader` |
| `reader.push_chunk(text)`, `reader.push_bytes(bytes)` | `Result<Void, JSONStreamError>`; a chunk holds at most 64 KiB |
| `reader.finish()` | `Result<Dynamic, JSONStreamError>` |
| `reader.cancel()` | `Void` |
| `JSONStreamWriter.create(value, max_chunk_bytes, limits)` | `Result<JSONStreamWriter, JSONStreamError>`; 1 to 65536 bytes per chunk |
| `writer.next_chunk()` | `JSONStreamChunk`: `Data(chunk: String)`, `End`, or `Error(error)` |
| `writer.cancel()` | `Void` |

`JSONStreamError` is `InvalidLimits`, `InvalidChunkSize`, `ChunkTooLarge`,
`DocumentTooLarge`, `OutputTooLarge`, `InvalidDocument`, `InvalidState`,
`Cancelled`, or `Io`.

## Typed codecs

Typed conversion is explicit and uses the `JSONCodec<T>` contract. A manual
codec controls validation and construction. A concrete class that implements
`JSONCodec<T>` with both methods omitted requests compile-time generation;
generation validates the declared schema and recursively converts supported
field types without scanning runtime objects.

```zirk
import { JSON, JSONCodec } from std.json;
import { println } from std.io::stdout;

class Person {
    name: String;
    construct(name: String) { this.name = name; }
}

class PersonCodec implements JSONCodec<Person> {
    decode(value: Dynamic): Person {
        inmut object: Object = value as Object;
        return Person(object.name as String);
    }

    encode(value: Person): Dynamic {
        inmut object: Object = { name: value.name };
        return object;
    }
}

fn main(): Void throws JsonConversionError {
    inmut document = "\{\"name\":\"Ada\"\}";
    inmut codec: PersonCodec = PersonCodec();
    inmut person: Person = JSON.decode<Person>(document, codec);
    inmut encoded: String = JSON.encode(person, codec);
}
try { main(); } catch JsonConversionError(error) { println(error.message()); }
```

A codec's `decode` method may validate a dynamic object against one or more
contracts before constructing its result. Missing properties, incorrect types,
and contract violations use ordinary Zirk errors and can be caught by the
caller. `JSON.encode` first asks the codec for an ordinary JSON-compatible value
and then delegates to `JSON.stringify`.

A generated codec reads a document without building `Dynamic` values. `JSON.decode`
checks and indexes the whole document in one pass, and the generated method
takes each declared field from that index. It applies the same limits and
rejects the same documents as `JSON.parse`. A property that the class does not
declare is checked as JSON and then ignored. `Person.decode_json(value)` does the
same from a value that is already parsed, so prefer `JSON.decode` when you have
the text.

| Member | Use |
| --- | --- |
| `JSON.decode(text, codec)` | one value, under the default limits |
| `JSON.decode_with_limits(text, codec, limits)` | one value, under your own `JSONLimits` |
| `JSON.decode_list(text, codec)` | a document that is an array, as `List<T>` |
| `JSON.decode_list_with_limits(text, codec, limits)` | the same, under your own `JSONLimits` |

`decode_list` decodes each item with the codec, which may be generated or
manual, and throws `JsonConversionError` when the document is not an array. With
your own limits, the size of the document bounds how many values it may hold,
so a large file only needs limits that admit it:

```zirk
import { JSON, JSONCodec, JSONLimits } from std.json;
import { println } from std.io::stdout;

class Sale implements JSONCodec<Sale> {
    id: Int64;
    city: String;

    construct(id: Int64, city: String) {
        this.id = id;
        this.city = city;
    }
}

fn main(): Void throws JsonConversionError {
    inmut limits = JSONLimits(16777216, 8, 65536, 1000000, 64);
    inmut text = "[\{\"id\":1,\"city\":\"Lota\"\},\{\"id\":2,\"city\":\"Arica\"\}]";
    for sale in JSON.decode_list_with_limits<Sale>(text, Sale(0, ""), limits) {
        println("{sale.id} {sale.city}");
    }
}
try { main(); } catch JsonConversionError(error) { println(error.message()); }
```

A value that does not fit its field throws `JsonConversionError`: the declared
shape is checked first, and then each field in order. An integer field accepts
only a number written without a fraction or exponent, and a `Char` field accepts
only text with a single character.

Generated codecs preserve field defaults when a property is absent. When JSON
supplies an immutable defaulted field, the generated construction path decodes
that value before the instance is complete; it does not mutate the field after
construction. Manual `Codec implements JSONCodec<T>` implementations remain
unchanged, and a partial manual implementation is rejected rather than mixed
with generated methods. Generated support is partial until the full native
target matrix passes. The [generated codec fixtures](../../../crates/zirk-cli/tests/corpus/valid/json_generated_codec_field_defaults.zrk)
cover omitted and supplied immutable defaults on the local native/interpreter
paths.

## Limits and errors

Strict parsing enforces a 16 MiB input limit, a nesting limit of 128, valid JSON
syntax, and unique object keys after escape decoding. For example, `"x"` and
`"\\u0078"` are duplicate keys. `JSONLimits` configures document bytes, depth,
decoded string bytes, items per container, and numeric-token bytes; hard runtime
ceilings still apply. Parsing and serialization enforce the relevant limits
before unbounded value-tree or output-buffer growth. Failures use
`JsonConversionError`, which callers can handle with `try`/`catch`.

Strict parse/stringify, caller-limited parse and stringify, JSON Pointer,
JSONPath, pretty output, RFC 8785 canonical output, Draft 2020-12 schema
validation, and JSON5 parsing are implemented. Typed conversion supports
explicit `JSONCodec<T>` implementations and compile-time generation for the
currently supported field and enum compositions. The public `JSONStreamReader`
accepts `String` and `Array<Byte>` chunks; bytes may split a UTF-8 scalar. It
feeds a bounded one-chunk channel into the parser and retains no second full
source-document buffer. The public pull `JSONStreamWriter` serializes on a
worker into a bounded one-chunk channel instead of materializing the serialized
document. Its output can be consumed by any caller-managed sink; the tested
filesystem integration demonstrates that a caller may combine synchronous
chunk pulls with its own I/O strategy. The JSON reader and writer methods are
synchronous Zirk calls; `std.json::stream` provides the suspending transfers.
Limits, cancellation, terminal state, and serialization failures have explicit
outcomes. A syntax error is reported by `finish`, not by the push that carried
it. The parser still materializes the final JSON value tree, as required by the
ordinary `Dynamic` API.

## Sources, sinks, and files

`std.json::stream` moves documents between a byte source or sink and JSON
values. It is a separate module because its file adapters use `std.fs`;
importing `std.json` or `std.json::json` brings in no filesystem code.

```zirk
import { JSON, JSONLimits } from std.json;
import { JSONStream } from std.json::stream;
import { Path } from std.path::path;
import { println } from std.io::stdout;

match JSONStream.read_file(Path("settings.json"), JSONLimits.defaults()) {
    Ok(value) => {
        match JSONStream.write_file(Path("copy.json"), value, JSONLimits.defaults()) {
            Ok(_) => { }
            Error(_) => println("not written");
        };
    }
    Error(_) => println("not read");
}
```

| Declaration | Members |
| --- | --- |
| `contract JSONSource` | `read(max_bytes: UInt64): Result<Array<Byte>, JSONStreamError>`; an empty array is the end |
| `contract JSONSink` | `write(bytes: Array<Byte>): Result<Void, JSONStreamError>`; takes all of them or fails |
| `JSONFileSource(file)`, `JSONFileSink(file)` | adapters over an open `File` that the caller closes |
| `JSONStream.read(source, limits)` | `Result<Dynamic, JSONStreamError>` |
| `JSONStream.write(sink, value, limits)` | `Result<Void, JSONStreamError>` |
| `JSONStream.read_file(path, limits)` | `Result<Dynamic, JSONStreamError>` |
| `JSONStream.write_file(path, value, limits)` | `Result<Void, JSONStreamError>`; creates or replaces the file |

A source or sink may suspend, so other tasks progress during a transfer, and
cancelling the task releases the reader or writer. An HTTP body or a socket
adapts by implementing the contract.

`read` applies the limits and syntax of `JSON.parse`, whatever the chunk
boundaries. A source failure is returned as it is, a rejected document is
`InvalidDocument`, and one over the document limit is `DocumentTooLarge`; no
partial value is published. `write` produces the bytes of `JSON.stringify` in
chunks of at most 64 KiB without holding the whole output. After a failure the
sink holds part of the document. Reading and writing files needs
`filesystem.read` and `filesystem.write` approval for them.

In the browser, `JSONStreamReader`, `JSONStreamWriter`, and `JSONStream` run
without worker threads and give the same values, limits, and errors. There the
reader parses on `finish` and the writer serializes when created, each bounded
by the document limit. File adapters are not available, and the browser's
instruction limit bounds the size of a document that can be transferred.

Executable evidence: [native/interpreter JSON parity](../../../crates/zirk-cli/tests/object_engine_parity.rs), [JSON corpus fixture](../../../crates/zirk-cli/tests/corpus/valid/json_stringify_dynamic.zrk), [public synchronous streaming fixture](../../../crates/zirk-cli/tests/corpus/valid/json_streaming_public_api.zrk), and [runtime-core JSON conformance and stream tests](../../../crates/zirk-runtime-core/src/json.rs), [sources and sinks](../../../crates/zirk-cli/tests/corpus/valid/json_stream_source_sink.zrk), and [file and cancellation tests](../../../crates/zirk-cli/tests/std_json_stream.rs).

---

**Previous:** [← std.http](12-std-http.md) · **Next:** [std.crypto →](14-std-crypto.md)
