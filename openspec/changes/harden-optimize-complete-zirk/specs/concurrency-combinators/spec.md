## ADDED Requirements

### Requirement: Combinator results support inferred bindings

A binding initialized from a `Concurrent.of` terminal SHALL compile the same with an inferred type as with the equivalent explicit type.

#### Scenario: Inferred `first` result
- **WHEN** `inmut r = Concurrent.of(...).first()` is compiled without a type annotation
- **THEN** it compiles and yields the same value as the annotated form
