## MODIFIED Requirements

### Requirement: Iteration via contract

`Iterable<T>` SHALL be the source contract for explicit spread in calls, collection literals, and rest destructuring. Spread SHALL use the iterable's documented order and ordinary iteration read, invalidation, transfer, and sharing rules.

#### Scenario: User iterable spread
- **WHEN** an object implementing `Iterable<Int32>` is used as `...source`
- **THEN** its iterator supplies the expanded `Int32` values in order
