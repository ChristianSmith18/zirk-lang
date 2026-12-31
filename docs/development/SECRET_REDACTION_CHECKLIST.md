# Secret Redaction Maintainer Checklist

This checklist is a review gate for every output path that can inspect or
serialize a runtime value. It applies to ordinary formatting, structured
diagnostics, execution traces, debugger views, heap snapshots, test reports,
and tool output.

## Before adding or changing an output sink

- [ ] Identify every path from a `SecretString` to the sink, including nested
  lists, maps, records, captured values, and thrown errors.
- [ ] Route rendering through the shared secret-aware formatting or
  serialization boundary. Do not read or serialize the private payload as an
  ordinary string.
- [ ] If the sink cannot preserve redaction, make it reject or omit the
  secret-bearing value before producing output.
- [ ] Add a sink-specific executable test containing a direct secret, nested
  secrets, a captured secret where closures are supported, and a
  secret-bearing error.
- [ ] Assert that the expected redaction marker is present and the original
  secret bytes are absent from the complete output, including structured
  fields and secondary diagnostic lines.
- [ ] Exercise both human-readable and structured modes when the sink supports
  both.
- [ ] Record the sink and its tests in the relevant standard-library or
  runtime documentation.

## Review gate

Do not merge a new output sink until every applicable item above has evidence
in code and tests. A declaration in a specification or handbook is not
evidence that a sink exists or is redaction-safe. If a debugger, snapshotter,
test reporter, or tool serializer is not implemented, keep its status marked
as unavailable or unverified and retain this gate for its future
implementation.

## Inventory of rendering places

A secret class is one with the `__secret_payload` field, declared by
`std.environment.SecretString` and `std.environment::file.EnvFile` or inherited
from them. Serialization writes the
marker `<redacted>`, dynamic property access reports the field as absent, and
the debugger shows the marker.

Test names refer to `crates/zirk-cli/tests/secret_redaction.rs` (CLI),
`crates/zirk-browser/src/lib.rs` (browser), and the file named otherwise.

| Place | Code | Test |
| --- | --- | --- |
| Printing on standard output and error, `to_string()`, interpolation, nullable values, captured values | `SecretString.to_string` in `stdlib/std/environment/environment.zrk`; `lower_to_string_of` in `crates/zirk-ir/src/lower.rs` | CLI `text_rendering_of_direct_derived_and_captured_secrets` |
| Default rendering of classes, generic classes, tuples, enum payloads, lists, arrays, maps, deques, queues | `lower_default_render_to_string`, `lower_enum_to_string`, `lower_collection_to_string` in `lower.rs` | CLI `default_rendering_of_aggregates_and_collections` |
| Dynamic property reads, JSON pointer, spread, structural access through `Object` | class descriptor in `crates/zirk-codegen-llvm/src/emit.rs`; `descriptor_field` in `crates/zirk-runtime/src/object.rs`; `ObjectGet`, `ObjectConform`, `ObjectSet` in `crates/zirk-interpreter/src/lib.rs` | CLI `dynamic_property_access_offers_no_payload`, browser `browser_output_and_trace_hold_no_part_of_a_secret` |
| Writing a property of the same name through `Object`, on a secret and on a derived class; the value an HTTP request sends afterwards | same as the row above; a write creates an ordinary property and leaves the payload field alone | CLI `writing_through_an_object_view_leaves_the_sent_secret_unchanged`, browser `writing_through_an_object_view_leaves_the_secret_field_alone` |
| JSON serialization: compact, pretty, canonical, limited, streaming | `object_json_value` in `object.rs`; `json_value` in the interpreter | CLI `json_serialization_writes_the_marker`, browser `browser_output_and_trace_hold_no_part_of_a_secret` |
| Generated JSON codecs | `json_codec_encode_code` in `crates/zirk-sema/src/checker.rs` rejects the field type | CLI `generated_codecs_and_compile_errors_do_not_quote_a_secret_value` |
| Error messages, codes, caught and thrown values, background error handlers, stack traces | `Throwable` methods in the program; `zirk_rt_stack_trace` text in `crates/zirk-runtime/src/exceptions.rs` | CLI `thrown_values_and_stack_traces_stay_redacted` |
| Uncaught-exception and fatal reports (plain and structured) and the default background failure report | `zirk_rt_uncaught_exception`, `crates/zirk-runtime/src/failure.rs`, `executor.rs`; all write fixed text | CLI `failure_reports_carry_fixed_text` |
| HTTP values holding credentials | `HTTPProxy` in `stdlib/std/http/http.zrk` | CLI `http_values_holding_a_secret_stay_redacted` |
| Debugger variables, including frames of the secret's own methods | `debug_snapshot` in the interpreter; the debug adapter offers no evaluation or watch request | browser `no_debugger_snapshot_shows_any_part_of_a_secret`; interpreter `execution_trace_redacts_secret_string_payload_fields_in_derived_layouts` |
| Execution trace | `trace_record` and `is_secret_trace_field` in the interpreter | browser `browser_output_and_trace_hold_no_part_of_a_secret`; the interpreter test above |
| Native debug information | `debug_type` in `emit.rs`: opaque types without members | `native_debug_information_describes_no_object_members` in `crates/zirk-codegen-llvm/tests/emission.rs` |
| Compile-time constants, decorator reports, OpenAPI output | `is_const_constructor` in `crates/zirk-sema/src/const_eval.rs` admits no secret | `a_secret_cannot_be_built_at_compile_time` in the same file |
| Compiler and language-server diagnostics | rendered from source text and types, never from runtime values | CLI `compiler_diagnostics_do_not_show_the_value_a_secret_was_built_from` |

Not present in the toolchain, so there is nothing to test yet: a logging
library, an assertion construct or test runner, runtime reflection beyond the
`Object` view above, and heap snapshots.
