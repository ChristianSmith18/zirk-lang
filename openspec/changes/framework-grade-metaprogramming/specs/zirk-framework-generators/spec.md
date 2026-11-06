## Purpose

Defines deterministic build generators that transform explicitly declared template or schema inputs into ordinary Zirk source and typed framework descriptors without granting host effects to decorators.

## ADDED Requirements

### Requirement: Generators declare complete inputs and outputs
Each project generator SHALL declare its implementation identity and version, configuration, input files, output root, and resource limits. The toolchain SHALL reject undeclared reads, outputs outside the project-generated root, overlapping output ownership, and dependency cycles before publishing generated results.

The `.zkinit` `generators` section SHALL bind each generator package and exact semantic version to a declared dependency and the same exact version in `zirk.lock`, including its source locator and SHA-256 integrity. Inputs SHALL be explicit literal project-relative file paths; output roots SHALL be project-relative directories. Typed config values SHALL be strings, signed 64-bit integers, booleans, or arrays of those scalar types, with no nested objects. Required positive budgets SHALL declare `max_steps`, `max_input_bytes`, `max_output_bytes`, and `max_files`; parser maxima SHALL be 1,000,000,000 steps, 512 MiB input, 64 MiB output, and 10,000 files.

Before a caller reads any input bytes, generator validation SHALL resolve the project root, exact lock entry, input files, and output roots; reject symlink escapes, non-files, input-size overflow, and overlapping resolved outputs; and return canonical in-root paths to the executor.

#### Scenario: A component generator declares a template input
- **WHEN** a project generator reads a declared template file
- **THEN** the template digest is recorded as a build input and changing it invalidates the generated component output

#### Scenario: A generator attempts an undeclared file read
- **WHEN** a generator requests a file that is not in its declared input set
- **THEN** generation fails before exposing that file's contents

#### Scenario: Two generators claim the same output
- **WHEN** two generators declare the same output path
- **THEN** project validation rejects the configuration before either generator runs

### Requirement: Generator execution is explicit, pure, bounded, and transactional
Generator transformations SHALL receive only declared input bytes and explicit configuration. They SHALL NOT access the network, environment, clock, random state, process state, or undeclared filesystem data. Execution SHALL obey documented CPU, memory, output-size, and recursion budgets. All outputs SHALL be staged and published atomically only after the entire generator set succeeds.

Version 1 generators SHALL be public pure package functions named `generate_<id>`, where hyphens in the manifest generator id are replaced with underscores. Their exact signature SHALL be `generate_<id>(inputs: List<Array<Byte>>, config_json: String): String`. `inputs` SHALL contain one immutable byte array per declared input in manifest order. `config_json` SHALL be canonical JSON preserving the manifest's typed scalar and array values. The returned JSON SHALL be an object with exactly `schema_version: 1` and `files`; each file SHALL contain exactly a project-relative `path` and UTF-8 `content`. Paths SHALL be unique, relative, and contained beneath the declared output root. The generator function and every reachable function SHALL pass the isolated compile-time profile before execution. The CLI SHALL reject missing exports, incompatible signatures, malformed output, and unsupported schema versions before publication.

#### Scenario: Generator output is reproducible
- **WHEN** the generator version, declared inputs, and configuration are unchanged
- **THEN** it produces byte-identical outputs regardless of host platform or invocation order

#### Scenario: A generator exceeds a limit or fails
- **WHEN** a transformation exceeds a resource limit or returns an error
- **THEN** the toolchain publishes none of that generator graph's staged outputs and reports the generator and input provenance

#### Scenario: A generator tries to use a host effect
- **WHEN** the selected entry or any reachable function performs filesystem, network, environment, clock, random, process, output, FFI, or unclassified host access
- **THEN** compile-time preflight rejects the generator before it can observe declared input bytes

#### Scenario: A generator returns an invalid output path
- **WHEN** the generator returns an absolute path, parent traversal, duplicate path, or path outside its declared output root
- **THEN** output validation fails before staging or replacing any prior generated files

### Requirement: Generated source is checked as ordinary Zirk
Generated `.zrk` output SHALL be parsed, resolved, type-checked, effect-checked, safety-checked, and included in the declared project source graph before compilation. Generated declarations SHALL retain generator, input, and source-map provenance and SHALL NOT silently replace handwritten declarations.

#### Scenario: A template references an unknown component member
- **WHEN** a template generator emits code that refers to a nonexistent or inaccessible component member
- **THEN** normal Zirk checking rejects the output and maps the diagnostic to the template and component declaration

#### Scenario: Generated output collides with handwritten API
- **WHEN** generated and handwritten declarations define the same public name
- **THEN** compilation reports both origins and commits neither conflicting generated API

### Requirement: Templates and persistence mappings use framework generators
Framework packages MAY provide versioned generators for component templates and persistence mapping schemas. The bounded v1 component template subset SHALL support only `{{ member }}` string interpolation and `on:event="method"` event bindings. Interpolations SHALL resolve to public `String` attributes declared by matching `Text` or `Input` component descriptors. Event bindings SHALL resolve to public zero-argument `Void` methods declared by a matching `Event` descriptor; their declared effects SHALL be retained by generated callback adapters. Unknown members, private or mismatched members, unsupported types, malformed delimiters, and arbitrary expressions SHALL fail before runtime with template source ranges. Generated HTML text and attribute values SHALL be escaped. Event attributes SHALL produce typed direct-call adapters, without runtime reflection. Generated artifacts SHALL carry template-to-Zirk source-map entries. `.zpkg` framework metadata SHALL preserve each binding's component reference, template path/range, generated source path/line, and member name, and the package verifier SHALL reject stale or malformed references. Persistence descriptors SHALL reference declared typed fields, codecs, keys, relations, and constraints. Version 1 persistence codecs SHALL be closed to exact scalar type pairs: `string`/`String`, `bool`/`Boolean`, signed and unsigned integer widths/their same-width Zirk integers, and `float32`/`Float32` or `float64`/`Float64`; nullable, aggregate, and user-defined fields SHALL fail until a codec contract is explicitly added. Persistence constraints SHALL be data-only `not_null`, `unique`, or `index` constraints over declared mapped fields. Relation names SHALL resolve statically to a declared entity and a mapped key field; generated row adapters SHALL preserve those resolved type references and SHALL NOT perform runtime name lookup or database I/O. Generator output SHALL use ordinary Zirk and existing runtime contracts rather than adding hidden decorator or reflection behavior.

#### Scenario: A component template has a valid binding
- **WHEN** a template binds to a declared component input or output with a compatible type
- **THEN** generation succeeds and emits a typed component artifact

#### Scenario: A template uses the bounded component binding syntax
- **WHEN** a template interpolates a public `String` attribute or binds an event to a public zero-argument `Void` method declared in component metadata
- **THEN** generation emits HTML-escaped render code, direct typed event adapters, and source-map entries for every binding

#### Scenario: A component template uses an unsupported expression
- **WHEN** a template references an undeclared or private member, uses an unsupported value type, passes event arguments, or contains an arbitrary expression
- **THEN** generation reports the template range and member before runtime and emits no partial artifact

#### Scenario: A persistence mapping refers to an incompatible field
- **WHEN** a mapping assigns a column representation incompatible with its declared Zirk field or codec
- **THEN** generation fails with a field- and schema-linked diagnostic before database operations
