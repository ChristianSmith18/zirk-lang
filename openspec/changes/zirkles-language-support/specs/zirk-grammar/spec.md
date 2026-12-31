## ADDED Requirements

### Requirement: Decorator family clauses are parsed explicitly

The grammar SHALL recognize an optional `implements` clause with a comma-separated list of contract names after a decorator header and before its body, in any order with the dependency clauses. It SHALL preserve source order and spans.

#### Scenario: Two families

- **WHEN** `fn dec Query(path: String = "") implements RouteDecorator, ParameterDecorator { ... }` is parsed
- **THEN** the decorator node contains both names in that order
