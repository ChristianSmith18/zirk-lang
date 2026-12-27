## ADDED Requirements

### Requirement: JSON documents are read and written asynchronously

`std.json::stream` SHALL read a document from, and write a value to, a suspending byte source or sink defined by public contracts, and SHALL provide file implementations. Reading SHALL apply the same limits, syntax, and errors as `JSON.parse`, and writing SHALL produce the same bytes as `JSON.stringify` without holding the whole document in memory. Cancellation SHALL release the source, sink, and native state. Importing `std.json::json` SHALL NOT bring in filesystem effects.

#### Scenario: Same result as synchronous parsing
- **WHEN** a document split at arbitrary byte boundaries, including inside a character, is read from a suspending source
- **THEN** the value equals the result of `JSON.parse`

#### Scenario: Failed write
- **WHEN** the sink fails after part of the document
- **THEN** the operation returns a typed error and reports no success

#### Scenario: Source fails
- **WHEN** the source returns an error before the end
- **THEN** the reader returns that failure and no partial value

## MODIFIED Requirements

### Requirement: Extended JSON APIs preserve one bounded ordinary-value model

The bundled `std.json` package SHALL expose generated codecs, configurable bounded parsing and serialization limits, JSON Pointer, RFC 9535 JSONPath, incremental streaming reader and writer operations with synchronous and suspending forms, pretty output, RFC 8785-compatible canonical output for its supported I-JSON domain, JSON Schema 2020-12 validation, and a separate JSON5 parser. The push reader and pull writer SHALL remain synchronous; suspending adapters SHALL be separate operations. These APIs SHALL materialize ordinary Zirk values and use typed errors; they SHALL NOT introduce an incompatible second public JSON object model. Network retrieval of schemas SHALL NOT occur implicitly. Limits SHALL have safe defaults and hard ceilings, and streaming SHALL report errors without publishing partial success.

#### Scenario: Generated codec validates a declared type

- **WHEN** a concrete data class `T` declares `implements JSONCodec<T>` without handwritten codec methods and decodes JSON into `T`
- **THEN** required properties, types, optionality, and nested codecs are checked without runtime field scanning or user-written per-field boilerplate

#### Scenario: Generated codec preserves and overrides immutable field defaults

- **WHEN** a derived class has an immutable field initializer and JSON omits or supplies that property
- **THEN** omission retains the initializer value, while a supplied value is decoded and assigned during construction without mutating the completed instance

#### Scenario: Manual codecs remain explicit

- **WHEN** a class implements `JSONCodec<U>` for a different type `U` and declares both codec methods
- **THEN** the compiler preserves the hand-written implementation; a partial implementation of only one codec method is rejected with a source diagnostic

#### Scenario: Generated codecs preserve algebraic enum tags, payloads, and generic substitutions

- **WHEN** a generated codec encodes or decodes a concrete algebraic enum field, including concrete generic instantiations and payloads nested in supported collections
- **THEN** it uses a validated `{"$variant":"Variant","$payload":{"field":value}}` object for payload alternatives, a tag-only object for nullary alternatives of that enum, and rejects unknown tags, missing payloads, or extra payload fields with `JsonConversionError`; traditional no-payload enums retain their variant-name string representation

#### Scenario: Caller configures limits within hard ceilings

- **WHEN** a caller supplies JSON input, depth, string, collection, or number limits above or below defaults
- **THEN** values within the hard ceiling are honored and attempts to exceed it fail with a typed limit error

#### Scenario: Pointer and path query select documented matches

- **WHEN** JSON Pointer or JSONPath is applied to an ordinary parsed JSON value
- **THEN** pointer resolution follows RFC 6901 and query selection follows RFC 9535, returning typed syntax/evaluation errors and deterministic bounded results

#### Scenario: Streaming reader reaches a configured limit

- **WHEN** a streaming parse reaches a configured byte, depth, token, or collection limit
- **THEN** it stops at a documented boundary, returns a typed error, and does not expose a partial document as success

#### Scenario: Public JSON streaming is synchronous

- **WHEN** a caller pushes reader chunks and finishes the document or pulls writer chunks
- **THEN** each operation completes as a synchronous call without task suspension

#### Scenario: Canonical output rejects out-of-domain numbers

- **WHEN** canonical output receives a value outside the supported RFC 8785/I-JSON numeric domain
- **THEN** it returns a typed canonicalization error rather than silently rounding exact Zirk numeric data

#### Scenario: Schema validation resolves only authorized local references

- **WHEN** a schema uses a local reference or requests a remote reference without an explicit resolver
- **THEN** local validation is bounded and remote retrieval is rejected unless the caller supplies an explicit authorized resolver

#### Scenario: JSON5 syntax remains separate from strict JSON

- **WHEN** JSON5 input uses comments, unquoted identifier keys, single-quoted strings, trailing commas, or JSON5 numeric syntax
- **THEN** the JSON5 parser accepts valid JSON5, returns ordinary Zirk values with typed errors for invalid input, and strict `JSON.parse` retains strict JSON behavior
