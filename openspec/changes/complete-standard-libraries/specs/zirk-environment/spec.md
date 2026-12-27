## ADDED Requirements

### Requirement: Existing output sinks have executable redaction coverage

Text rendering, interpolation, collection rendering, error messages, uncaught-failure reports, debugger variables, watch expressions and evaluation results, execution traces, JSON serialization, structured CLI and language-server output, and HTTP diagnostics SHALL each have a test that places a `SecretString` inside a nested value and finds no part of its payload in the produced bytes. JSON serialization of a secret SHALL fail with a typed error or emit the redacted marker, never the payload. A derived secret from `with_prefix` SHALL be covered equally.

#### Scenario: Debugger shows a class holding a secret
- **WHEN** the debugger expands an object with a `SecretString` field
- **THEN** the field shows the redacted marker and offers no child with the payload

#### Scenario: Secret in an uncaught error
- **WHEN** an uncaught exception carries a value with a secret
- **THEN** the report on standard error contains only the marker
